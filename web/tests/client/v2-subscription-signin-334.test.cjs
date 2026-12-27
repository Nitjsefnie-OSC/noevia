'use strict';
// #334 subscription sign-in, slice 2 (contract 2026-12-04-cli-runner-contract.md): the AI pane's rows for the caller's own sign-ins and the
// sign-in sheet. jsdom through Vite SSR with a fetch stub that plays the runner (not a real browser). xterm cannot run in jsdom, so
// @xterm/xterm and @xterm/addon-fit are aliased to tests/client/fakes/xterm.js, which keeps what is written as text and lets the test type.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { withDom, json } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const FAKE = path.join(__dirname, 'fakes', 'xterm.js');
const OUT_MARKER = 'QA-OUT-MARKER-7781';
const CLAUDE_URL = 'https://claude.ai/oauth/authorize?code=true&client_id=qa';
const EVIL_URL = 'https://evil.example/steal?session=qa';
const LOGIN_ID = 'lg_0123456789abcdef0123456789abcdef';
const EVENTS = `/api/cli-providers/claude/login/${LOGIN_ID}/events`;

let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({
    configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom',
    plugins: [(await import('@vitejs/plugin-react')).default()],
    resolve: { alias: [
      { find: /^@xterm\/xterm\/css\/xterm\.css$/, replacement: path.join(__dirname, 'fakes', 'empty.css') },
      { find: /^@xterm\/xterm$/, replacement: FAKE },
      { find: /^@xterm\/addon-fit$/, replacement: FAKE },
    ] },
  });
});
test.after(async () => { await server.close(); });

const provider = (cli, over = {}) => ({
  cli,
  title: { claude: 'Server title claude', agy: 'Server title agy', freebuff: 'Server title freebuff' }[cli],
  via: 'server via',
  installed: cli !== 'freebuff',
  version: { claude: '2.1.40', agy: '1.4.2', freebuff: null }[cli],
  state: { claude: 'signed_out', agy: 'unknown', freebuff: 'not_installed' }[cli],
  plan: null, email: null, checkedAt: null, canSignIn: cli !== 'freebuff', loginId: null,
  ...over,
});

/** A fake runner behind the fetch stub, in the contract's shapes (§5.1, §14): the login prints lines, an evil.example address and a claude.ai
 *  one (with a `url` event for each, as a misbehaving server would), then waits for CODE123. Every event carries an id from a per-login sequence
 *  that starts at 1 and goes up by 1 for every event of any kind. A resume returns the ids greater than `after`; a first attach (or a server
 *  that no longer holds the position) sends the latest `url` with a fresh id, the whole buffer as one `out` with replay: true, then a finished
 *  login's `exit` and `status`. `status` is `{ t, provider }`. `rawStatus` replaces the status event for one test. */
function runner({ flag = true, list404 = false, rows = {}, busy = 0, retryAfter = '1', timeoutMs = 0, existing = null } = {}) {
  const st = {
    listed: [],
    rows: { claude: provider('claude', rows.claude), agy: provider('agy', rows.agy), freebuff: provider('freebuff', rows.freebuff) },
    busy, login: null, streams: [], inputs: [], loginPosts: [], eventUrls: [], attaches: [], resizes: [], line: '',
  };
  const enc = new TextEncoder();
  const makeLogin = (id) => ({ id, seq: 0, log: [], exit: null });
  const emit = (ev) => {
    const login = st.login;
    const entry = { id: ++login.seq, ev };
    login.log.push(entry);
    for (const s of st.streams) s.send(entry);
  };
  const end = (code, reason) => {
    const login = st.login;
    if (!login || login.exit) return;
    login.exit = { code, reason };
    if (code === 0) st.rows.claude = { ...st.rows.claude, state: 'signed_in', plan: 'Max', email: 's…@gmail.com', loginId: null };
    else st.rows.claude = { ...st.rows.claude, loginId: null };
    emit({ t: 'exit', code, reason });
    emit(st.rawStatus ?? { t: 'status', provider: st.rows.claude });
    for (const s of [...st.streams]) s.close();
  };
  const script = () => {
    const steps = [
      { t: 'out', d: `Starting the sign-in. ${OUT_MARKER}\r\n` },
      { t: 'out', d: `Not this one: ${EVIL_URL}\r\n` },
      { t: 'url', href: EVIL_URL, host: 'evil.example' },
      { t: 'out', d: `Open this address to sign in:\r\n${CLAUDE_URL}\r\n` },
      { t: 'url', href: CLAUDE_URL, host: 'claude.ai' },
      { t: 'out', d: 'Paste code here if prompted > ' },
    ];
    steps.forEach((ev, i) => setTimeout(() => { if (st.login && !st.login.exit) emit(ev); }, 10 * (i + 1)));
    if (timeoutMs) setTimeout(() => end(124, 'timeout'), timeoutMs);
  };
  if (existing) {
    st.login = makeLogin(existing.id);
    for (const ev of existing.events) emit(ev);
    if (existing.exit) end(existing.exit.code, existing.exit.reason);
    st.rows.claude = { ...st.rows.claude, loginId: existing.id };
  }
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: flag } };
    if (rel === '/api/providers') return { providers: st.listed };
    if (rel.startsWith('/api/providers/status')) return { providers: [] };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/cli-providers' && method === 'GET') return list404 ? json({ error: 'not found' }, 404) : { providers: Object.values(st.rows) };
    let m;
    if ((m = /^\/api\/cli-providers\/(claude|agy|freebuff)\/refresh$/.exec(rel)) && method === 'POST') return st.next ? (st.rows[m[1]] = st.next.shift()) : st.rows[m[1]];
    if ((m = /^\/api\/cli-providers\/(claude|agy|freebuff)\/logout$/.exec(rel)) && method === 'POST') {
      st.rows[m[1]] = { ...st.rows[m[1]], state: 'signed_out', plan: null, email: null, loginId: null };
      return st.rows[m[1]];
    }
    if (rel === '/api/cli-providers/claude/login' && method === 'POST') {
      st.loginPosts.push(Date.now());
      if (st.busy > 0) { st.busy -= 1; return new Response(JSON.stringify({ error: 'Busy.', code: 'busy' }), { status: 429, headers: { 'content-type': 'application/json', 'retry-after': retryAfter } }); }
      st.login = makeLogin(LOGIN_ID);
      st.rows.claude = { ...st.rows.claude, loginId: st.login.id };
      script();
      return json({ loginId: st.login.id, expiresAt: Date.now() + 600000, events: `/api/cli-providers/claude/login/${st.login.id}/events` }, 201);
    }
    const base = st.login ? `/api/cli-providers/claude/login/${st.login.id}` : '\0';
    if (rel.startsWith(`${base}/events`) && method === 'GET') {
      st.eventUrls.push(rel);
      st.attaches.push([]);
      const sent = st.attaches[st.attaches.length - 1];
      const after = new URL(rel, 'http://x').searchParams.get('after');
      let ctrl;
      const stream = new ReadableStream({ start(c) { ctrl = c; }, cancel() { st.streams = st.streams.filter((s) => s !== handle); } });
      const handle = {
        send: (e) => { sent.push(e); try { ctrl.enqueue(enc.encode(`id: ${e.id}\ndata: ${JSON.stringify(e.ev)}\n\n`)); } catch { /* closed */ } },
        close: () => { st.streams = st.streams.filter((s) => s !== handle); try { ctrl.close(); } catch { /* closed */ } },
      };
      setTimeout(() => {
        const login = st.login;
        if (after !== null && !st.forgetPosition) {
          for (const e of login.log) if (e.id > Number(after)) handle.send(e);
        } else {
          const lastUrl = login.log.filter((e) => e.ev.t === 'url').pop();
          const outs = login.log.filter((e) => e.ev.t === 'out');
          if (lastUrl) handle.send({ id: ++login.seq, ev: lastUrl.ev });
          if (outs.length) handle.send({ id: ++login.seq, ev: { t: 'out', d: outs.map((e) => e.ev.d).join(''), replay: true } });
          for (const e of login.log) if (e.ev.t === 'exit' || e.ev.t === 'status') handle.send(e);
        }
        if (login.exit) handle.close(); else st.streams.push(handle);
      }, 5);
      return new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    if (rel === `${base}/input` && method === 'POST') {
      st.inputs.push(body);
      for (const ch of body.d) {
        if (ch === '\r') { const line = st.line; st.line = ''; if (line === 'CODE123') { emit({ t: 'out', d: '\r\nLogin successful.\r\n' }); end(0, 'done'); } }
        else if (ch >= ' ') st.line += ch;
      }
      return new Response(null, { status: 204 });
    }
    if (rel === `${base}/resize` && method === 'POST') { st.resizes.push(body); return new Response(null, { status: 204 }); }
    if (rel === `${base}/cancel` && method === 'POST') { setTimeout(() => end(130, 'cancelled'), 5); return new Response(null, { status: 204 }); }
    return undefined;
  };
  return { st, handler, emit, drop: () => { for (const s of [...st.streams]) s.close(); } };
}

async function openPane(d, chats = false) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { AccountsAiPane } = await d.ssr('/src/v2/shell/AccountsAiPane.tsx');
  const { AiAvailabilityOverride } = await d.ssr('/src/v2/data/ai-availability.tsx');
  const pane = d.React.createElement(TooltipProvider, null, d.React.createElement(AccountsAiPane));
  await d.mount(chats ? d.React.createElement(AiAvailabilityOverride, { value: { available: true, settled: true } }, pane) : pane);
}
const has = (d, sel) => d.q(sel) !== null;
/** Waits for a selector, then asserts it is there (so a missing feature fails on the assertion, not on a timeout). */
async function need(d, sel, what, timeout = 5000) {
  await d.waitFor(() => d.q(sel), { timeout, what }).catch(() => {});
  assert.ok(has(d, sel), `${what} (${sel})`);
  return d.q(sel);
}
async function soon(d, check, what, timeout = 5000) {
  await d.waitFor(check, { timeout, what }).catch(() => {});
  assert.ok(check(), what);
}
const termText = () => globalThis.__fakeXterm?.text ?? '';
async function openSheet(d, cli = 'claude') {
  await d.click(await need(d, `[data-cli-row="${cli}"] [data-cli-signin]`, `${cli} Sign in button`));
  await need(d, `[data-cli-sheet="${cli}"]`, 'sign-in sheet');
}
async function type(d, text) { await d.act(async () => { globalThis.__fakeXterm.type(text); }); await d.settle(30); }

test('flag off, or GET /api/cli-providers answers 404: no sign-in rows', async () => {
  for (const opts of [{ flag: false }, { list404: true }]) {
    const r = runner(opts);
    await withDom(server, { hash: '#/settings/accounts-ai', handler: r.handler }, async (d) => {
      await openPane(d);
      await d.waitFor(() => d.requests.some((q) => q.url === '/api/features'), { timeout: 5000, what: 'pane read' }).catch(() => {});
      await d.settle(200);
      assert.equal(d.qa('[data-cli-row]').length, 0, `no rows (${JSON.stringify(opts)})`);
      assert.equal(has(d, '[data-cli-load-error]'), false, 'a 404 is not an error');
      if (opts.flag === false) assert.equal(d.requests.some((q) => q.url === '/api/cli-providers'), false, 'flag off: the list is not even asked for');
    });
  }
});

test('rows: titles and subtitles from the page catalogue, the version in <code>, and the status words for every state', async () => {
  const r = runner({ rows: { claude: { state: 'signed_in', plan: 'Max', email: 's…@gmail.com' } } });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await soon(d, () => d.qa('[data-cli-row]').length === 4, 'three subscription cards plus other tools row');
    const row = (cli) => d.q(`[data-cli-row="${cli}"]`);
    const part = (cli, sel) => row(cli)?.querySelector(sel)?.textContent;
    assert.deepEqual(['claude', 'agy', 'codex', 'freebuff'].map((c) => part(c, '[data-cli-title]')), ['Claude (your subscription)', 'Gemini (your Google account)', 'ChatGPT (your subscription)', 'Freebuff']);
    assert.deepEqual(['claude', 'agy', 'codex', 'freebuff'].map((c) => part(c, '[data-cli-via]')), ['via Claude Code', 'via Google Antigravity', 'via OpenAI Codex', 'Terminal only']);
    assert.equal(part('claude', 'code'), '2.1.40');
    assert.equal(part('agy', 'code'), '1.4.2');
    assert.equal(part('claude', '[data-cli-status]'), 'Signed in as s…@gmail.com');
    assert.equal(part('agy', '[data-cli-status]'), 'Not checked yet');
    assert.equal(part('codex', '[data-cli-status]'), 'Not installed');
    assert.equal(part('freebuff', '[data-cli-status]'), 'Not installed');
    assert.doesNotMatch(d.text(), /Server title/, 'the server title is only a fallback');

    await d.click(row('claude'));
    await need(d, '[data-cli-detail="claude"]', 'claude detail');
    assert.equal(d.q('[data-cli-email]')?.textContent, 's…@gmail.com', 'the masked email as given');
    const states = [
      [{ state: 'checking' }, 'Checking…'],
      [{ state: 'not_installed', installed: false }, 'Not installed'],
      [{ state: 'signed_out' }, 'Not signed in'],
      [{ state: 'signed_in', plan: null, email: null }, 'Signed in'],
      [{ state: 'signed_in', plan: 'Pro', email: null }, 'Signed in · Pro'],
      [{ state: 'needs_attention' }, 'Needs attention'],
      [{ state: 'unavailable' }, 'Unavailable'],
    ];
    r.st.next = states.map(([over]) => provider('claude', over));
    for (const [, words] of states) {
      await d.click(await need(d, '[data-cli-refresh]', 'Check again'));
      await soon(d, () => part('claude', '[data-cli-status]') === words, `row reads "${words}" (got "${part('claude', '[data-cli-status]')}")`);
      assert.equal(d.q('[data-cli-detail-status]')?.textContent, words, `detail reads "${words}"`);
    }
    assert.equal(d.requests.filter((q) => q.url === '/api/cli-providers/claude/refresh' && q.method === 'POST').length, states.length, 'each Check again is a POST …/refresh');
  });
});

test('member: Sign in starts the login, links only the claude.ai address, sends typed input, and exit 0 reads "Signed in · Max"', async () => {
  const r = runner();
  await withDom(server, { role: 'member', hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await openSheet(d);
    const sheet = d.q('[data-cli-sheet="claude"]');
    assert.match(sheet.textContent, /This signs in your own Claude account\. Each person uses their own account; sharing one isn't allowed\./);
    assert.match(sheet.textContent, /One account per person\. Noevia doesn't switch accounts for you\./);
    assert.match(sheet.textContent, /Stored privately for your account on this server\./);
    assert.equal(r.st.loginPosts.length, 1, 'one POST …/login');
    await soon(d, () => termText().includes('Paste code here'), 'the login prompt reaches the terminal');
    assert.ok(termText().includes(EVIL_URL), 'the evil.example address stays plain text in the terminal');
    const link = await need(d, '[data-cli-open-page]', 'Open sign-in page');
    assert.equal(link.getAttribute('href'), CLAUDE_URL);
    assert.equal(link.getAttribute('target'), '_blank');
    assert.equal(link.getAttribute('rel'), 'noopener noreferrer');
    assert.equal(link.textContent, 'Open sign-in page');
    assert.equal(d.qa('a').some((a) => (a.getAttribute('href') || '').includes('evil.example')), false, 'no link to evil.example');
    assert.ok(r.st.resizes.some((s) => s.cols === 100 && s.rows === 30), 'the terminal size is posted to …/resize');
    assert.match(d.q('[data-cli-time-left]')?.textContent ?? '', /^Time left: (10:00|9:\d\d)$/);

    await type(d, 'CODE');
    await type(d, '123\r');
    await soon(d, () => r.st.inputs.map((i) => i.d).join('') === 'CODE123\r', `typed text reaches …/input in order (${JSON.stringify(r.st.inputs)})`);
    await soon(d, () => d.q('[data-cli-exit]')?.getAttribute('data-cli-exit') === 'done', 'exit shown');
    assert.equal(d.q('[data-cli-exit]').textContent, 'Signed in.');
    await soon(d, () => d.q('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Signed in as s…@gmail.com', 'the status event updates the row');
    assert.equal(has(d, '[data-cli-open-page]'), false, 'the link goes once the sign-in has ended');
    await d.click(d.q('[data-cli-close]'));
    await soon(d, () => !has(d, '[data-cli-sheet]'), 'sheet closes');
    assert.equal(d.q('[data-cli-email]')?.textContent, 's…@gmail.com');
    // Signed in, but the server lists nothing for it: said as it is, no promise, no green dot, and a way to ask again.
    await soon(d, () => d.q('[data-cli-row="claude"] [data-cli-gives="none"]')?.textContent === 'Signed in, no models in chats yet.', 'what it gives');
    assert.equal(d.q('[data-cli-row="claude"] [data-status-dot]').getAttribute('data-status-dot'), 'warning');
    assert.match(d.q('[data-cli-row="claude"] [data-cli-refresh]').textContent, /Try again/);
    assert.equal(d.qa('button').some((b) => /^Use\b/.test(b.textContent.trim())), false, 'no dead Use button');
  });
});

test('signed in and listed in the model picker: points to a project before #4133 and to any chat once chatSource is advertised', async () => {
  // Pre-#4133 (no chatSource on provider rows): points to the project route (never "Where the model runs")
  const r = runner({ rows: { claude: { state: 'signed_in' }, agy: { state: 'signed_in' } } });
  r.st.listed = [{ id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)' }];
  await withDom(server, { role: 'member', hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    const line = (cli) => d.q(`[data-cli-row="${cli}"] [data-cli-gives]`)?.textContent;
    await soon(d, () => /in projects/.test(line('claude') ?? ''), 'pre-#4133 Claude is said to work in projects');
    assert.equal(line('claude'), 'Its standard model: in projects');
    await d.click(d.q('[data-cli-row="claude"] [data-cli-gives] button'));
    assert.match(line('claude'), /Open a project and pick Claude from the model button\./);
    assert.equal(line('agy'), 'Signed in, no models in chats yet.', 'an account the picker does not offer');
  });

  // #4133 active (server advertises chatSource): points to the model button in any chat (incl. Gemini agy -> gemini-cli)
  const r2 = runner({ rows: { claude: { state: 'signed_in' }, agy: { state: 'signed_in' } } });
  r2.st.listed = [
    { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', chatSource: 'cli:claude-cli' },
    { id: 'gemini-cli', kind: 'gemini-cli', label: 'Gemini (your subscription)', chatSource: 'cli:gemini-cli' },
  ];
  await withDom(server, { role: 'member', hash: '#/ai', handler: r2.handler }, async (d) => {
    await openPane(d, true);
    const line = (cli) => d.q(`[data-cli-row="${cli}"] [data-cli-gives]`)?.textContent;
    await soon(d, () => line('claude') === 'Its standard model: in Chat', '#4133 Claude is said to work in chats');
    await soon(d, () => line('agy') === 'Its standard model: in Chat', '#4200 the Gemini card reads the gemini-cli row');
    await d.click(d.q('[data-cli-row="agy"] [data-cli-gives] button'));
    assert.match(line('agy'), /model button in any chat/);
  });
});

test('not signed in: no "coming next" line, only Sign in', async () => {
  const r = runner();
  await withDom(server, { role: 'member', hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await need(d, '[data-cli-row="claude"] [data-cli-signin]', 'Sign in');
    assert.equal(has(d, '[data-cli-gives]'), false);
  });
});

test('Cancel posts …/cancel and shows "Sign-in cancelled."', async () => {
  const r = runner();
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await openSheet(d);
    await soon(d, () => termText().includes('Paste code here'), 'prompt shown');
    await d.click(await need(d, '[data-cli-cancel]', 'Cancel sign-in'));
    await soon(d, () => d.q('[data-cli-exit]')?.getAttribute('data-cli-exit') === 'cancelled', 'cancelled shown');
    assert.equal(d.q('[data-cli-exit]').textContent, 'Sign-in cancelled.');
    assert.ok(d.requests.some((q) => q.url === `/api/cli-providers/claude/login/${LOGIN_ID}/cancel` && q.method === 'POST'));
    assert.equal(has(d, '[data-cli-cancel]'), false, 'no Cancel after the end');
    assert.ok(has(d, '[data-cli-retry]'), 'Try again offered');
  });
});

test('timeout: the time left counts down, then the end reads as a timeout', async () => {
  const r = runner({ timeoutMs: 1500 });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await openSheet(d);
    await need(d, '[data-cli-time-left]', 'time left');
    await soon(d, () => d.q('[data-cli-exit]')?.getAttribute('data-cli-exit') === 'timeout', 'timeout shown');
    assert.equal(d.q('[data-cli-exit]').textContent, 'The sign-in timed out after 10 minutes.');
    assert.equal(has(d, '[data-cli-time-left]'), false, 'no time left after the end');
  });
});

test('429: shows "Busy, try again in a moment." and tries again only after Retry-After', async () => {
  const r = runner({ busy: 1, retryAfter: '1' });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await openSheet(d);
    await need(d, '[data-cli-busy]', 'busy note');
    assert.equal(d.q('[data-cli-busy]').textContent, 'Busy, try again in a moment.');
    await soon(d, () => r.st.loginPosts.length === 2, 'a second login after Retry-After', 6000);
    assert.ok(r.st.loginPosts[1] - r.st.loginPosts[0] >= 900, `waited for Retry-After (${r.st.loginPosts[1] - r.st.loginPosts[0]} ms)`);
    await soon(d, () => termText().includes('Paste code here'), 'then the sign-in runs');
  });
});

test('reattach: a row with loginId reattaches without a new login; a replay clears the terminal; a dropped stream re-reads the rows and resumes after the last id', async () => {
  const r = runner({ existing: { id: LOGIN_ID, events: [{ t: 'out', d: 'First line.\r\n' }, { t: 'out', d: 'Paste code here if prompted > ' }] } });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    const btn = await need(d, '[data-cli-row="claude"] [data-cli-signin]', 'Show sign-in');
    assert.equal(btn.textContent, 'Show sign-in');
    await d.click(btn);
    await soon(d, () => termText() === 'First line.\r\nPaste code here if prompted > ', `replayed buffer shown once (${JSON.stringify(termText())})`);
    assert.equal(r.st.loginPosts.length, 0, 'no new login');
    assert.ok(globalThis.__fakeXterm.resets >= 1, 'a replay clears the terminal first');
    assert.equal(r.st.eventUrls[0], EVENTS, 'first attach asks for the whole buffer');

    const lists = d.requests.filter((q) => q.url === '/api/cli-providers').length;
    r.drop();
    await soon(d, () => r.st.eventUrls.length === 2, 'reconnects', 6000);
    assert.ok(d.requests.filter((q) => q.url === '/api/cli-providers').length > lists, 'the rows are read again after a drop (§13)');
    // Two events were logged (ids 1 and 2); the first attach sent the whole buffer as one `out` with the fresh id 3.
    assert.equal(r.st.eventUrls[1], `${EVENTS}?after=3`, 'resumes after the highest id seen');

    // A server that no longer holds that position replays the whole buffer: the terminal is cleared, not doubled.
    // The request is counted a moment before its stream is open, and dropping a stream that is not open yet drops nothing (#4462).
    await soon(d, () => r.st.streams.length === 1, 'the second stream is open');
    r.st.forgetPosition = true;
    const resetsBefore = globalThis.__fakeXterm.resets;
    r.drop();
    await soon(d, () => r.st.eventUrls.length === 3, 'reconnects again', 6000);
    // The replay arrives after the reconnect, later on a loaded host: wait for the terminal to be cleared and the text to be back (#3893), not for a set time.
    await soon(d, () => globalThis.__fakeXterm.resets > resetsBefore && termText() === 'First line.\r\nPaste code here if prompted > ', 'the replay clears the terminal and shows the text once', 6000);
    assert.equal(termText(), 'First line.\r\nPaste code here if prompted > ', 'replay after a reconnect does not double the text');
  });
});

test('Sign out asks first, posts …/logout, and the row reads "Not signed in" with no revoke warning when confirmed', async () => {
  const r = runner({ rows: { claude: { state: 'signed_in', plan: 'Max', email: 's…@gmail.com' } } });
  await withDom(server, { role: 'member', hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await need(d, '[data-cli-row="claude"]', 'claude row');
    assert.equal(has(d, '[data-cli-row="claude"] [data-cli-signin]'), false, 'no Sign in while signed in');
    await d.click(await need(d, '[data-cli-row="claude"] [data-cli-signout]', 'Sign out'));
    await need(d, '[data-cli-signout-dialog]', 'confirm dialog');
    assert.equal(d.requests.some((q) => q.url.endsWith('/logout')), false, 'nothing is sent before the confirm');
    await d.click(d.q('[data-cli-signout-confirm]'));
    await soon(d, () => d.q('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Not signed in', 'row reads Not signed in');
    assert.ok(d.requests.some((q) => q.url === '/api/cli-providers/claude/logout' && q.method === 'POST'));
    assert.equal(has(d, '[data-cli-email]'), false, 'no email after sign-out');
    assert.equal(has(d, '[data-cli-revoke-warning]'), false, 'confirmed revoke shows no warning');
  });
});

test('Sign out with unconfirmed provider revoke still clears local state and shows plain revoke guidance without echoing tokens (#4110)', async () => {
  const base = runner({ rows: { claude: { state: 'signed_in', plan: 'Max', email: 's…@gmail.com' } } });
  const handler = (rel, method, body, req, res) => {
    if (rel === '/api/cli-providers/claude/logout' && method === 'POST') {
      base.st.rows.claude = { ...base.st.rows.claude, state: 'signed_out', plan: null, email: null, loginId: null };
      return {
        ...base.st.rows.claude,
        revokeConfirmed: false,
        revokeFailure: 'timed_out',
        revokeWarning: 'SHOULD_NOT_ECHO_TOKEN_sk-ant-oat01-SECRET',
      };
    }
    return base.handler(rel, method, body, req, res);
  };
  await withDom(server, { role: 'member', hash: '#/ai', handler }, async (d) => {
    await openPane(d);
    await d.click(await need(d, '[data-cli-row="claude"] [data-cli-signout]', 'Sign out'));
    await need(d, '[data-cli-signout-dialog]', 'confirm dialog');
    await d.click(d.q('[data-cli-signout-confirm]'));
    await soon(d, () => d.q('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Not signed in', 'row reads Not signed in');
    const warn = await need(d, '[data-cli-row="claude"] [data-cli-revoke-warning]', 'revoke warning shown');
    assert.match(warn.textContent, /Signed out on this device; the provider did not confirm the revoke/);
    assert.match(warn.textContent, /claude\.ai/);
    assert.equal(warn.textContent.includes('SECRET'), false, 'UI must render catalogue copy, never raw server strings');
    assert.equal(has(d, '[data-cli-email]'), false, 'local email cleared');
  });
});

test('Freebuff: status only, no Sign in or Sign out', async () => {
  const r = runner({ rows: { freebuff: { installed: true, version: '0.3.0', state: 'signed_in' } } });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    const fb = await need(d, '[data-cli-row="freebuff"]', 'freebuff row');
    assert.equal(fb.textContent.includes('Terminal only'), true);
    assert.equal(fb.querySelector('[data-cli-signin]'), null, 'no Sign in');
    assert.equal(fb.querySelector('[data-cli-signout]'), null, 'no Sign out');
    assert.equal(d.requests.some((q) => q.url.startsWith('/api/cli-providers/freebuff/login')), false);
  });
});

test('a long paste goes to …/input in pieces of at most 4 KiB, in order, and nothing typed or shown reaches storage or the console', async () => {
  const r = runner();
  const seen = [];
  const saved = {};
  for (const k of ['log', 'info', 'warn', 'error', 'debug']) { saved[k] = console[k]; console[k] = (...a) => { seen.push(a.map(String).join(' ')); }; }
  try {
    await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
      await openPane(d);
      await openSheet(d);
      await soon(d, () => termText().includes('Paste code here'), 'prompt shown');
      const paste = `${'ä€"\\\u0001'.repeat(900)}${'x'.repeat(5000)}SECRET-PASTE-4242`;
      await type(d, paste);
      await soon(d, () => r.st.inputs.map((i) => i.d).join('') === paste, 'the whole paste arrives in order');
      const sizes = r.st.inputs.map((i) => Buffer.byteLength(JSON.stringify(i)));
      assert.ok(r.st.inputs.length >= 3, `split into pieces (${sizes})`);
      assert.ok(sizes.every((n) => n <= 4096), `every input body is at most 4 KiB (${sizes})`);
      const stores = [];
      for (const s of [d.w.localStorage, d.w.sessionStorage]) for (let i = 0; i < s.length; i++) stores.push(`${s.key(i)}=${s.getItem(s.key(i))}`);
      const all = [...stores, ...seen].join('\n');
      for (const secret of [OUT_MARKER, 'SECRET-PASTE-4242', 'Paste code here', 'evil.example']) assert.equal(all.includes(secret), false, `"${secret}" is not in storage or the console`);
    });
  } finally {
    for (const [k, v] of Object.entries(saved)) console[k] = v;
  }
});

test('a drop right after an `out` and before a `url`: the resume asks for the ids after the last one, so the url still arrives and Open sign-in page shows', async () => {
  const r = runner({ existing: { id: LOGIN_ID, events: [{ t: 'out', d: 'Open this address to sign in:\r\n' }] } });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await d.click(await need(d, '[data-cli-row="claude"] [data-cli-signin]', 'Show sign-in'));
    await soon(d, () => termText().includes('Open this address'), 'replayed buffer shown');
    r.emit({ t: 'out', d: `${CLAUDE_URL}\r\n` });
    await soon(d, () => termText().includes(CLAUDE_URL), 'the address line arrives live');
    const seen = r.st.login.seq;
    r.drop();
    // While no stream is open, the runner reports the address.
    r.emit({ t: 'url', href: CLAUDE_URL, host: 'claude.ai' });
    await soon(d, () => r.st.eventUrls.length === 2, 'reconnects', 6000);
    assert.equal(r.st.eventUrls[1], `${EVENTS}?after=${seen}`, 'resumes after the highest id seen');
    const link = await need(d, '[data-cli-open-page]', 'Open sign-in page after the resume');
    assert.equal(link.getAttribute('href'), CLAUDE_URL);
    assert.equal(termText().split(CLAUDE_URL).length - 1, 1, 'the resume does not repeat output');
  });
});

test('a status event in the flat shape is ignored: only {t:"status", provider} updates the row', async () => {
  const r = runner();
  r.st.rawStatus = { t: 'status', ...provider('claude', { state: 'signed_in', plan: 'Flat', email: 'f…@flat.example' }) };
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await openSheet(d);
    await soon(d, () => termText().includes('Paste code here'), 'prompt shown');
    const lists = d.requests.filter((q) => q.url === '/api/cli-providers').length;
    await type(d, 'CODE123\r');
    await soon(d, () => d.q('[data-cli-exit]')?.getAttribute('data-cli-exit') === 'done', 'exit shown');
    // With no status it can read, the page reads the rows itself, and the list (masked email, plan Max) is what the row shows.
    await soon(d, () => d.requests.filter((q) => q.url === '/api/cli-providers').length > lists, 'the rows are read again after the exit');
    await soon(d, () => d.q('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Signed in as s…@gmail.com' && d.q('[data-cli-row="claude"] [data-cli-plan]')?.textContent === 'Max', `the row reads the list, not the flat status (got "${d.q('[data-cli-row="claude"]')?.textContent}")`);
    await d.settle(100);
    assert.equal(d.text().includes('Flat'), false, 'nothing from the flat status is shown');
  });
});

test('first attach to a finished login: the latest url (fresh id), then the replay out, then exit and status, in that order', async () => {
  const r = runner({ existing: {
    id: LOGIN_ID,
    events: [{ t: 'out', d: `Not this one: ${EVIL_URL}\r\n` }, { t: 'url', href: EVIL_URL, host: 'evil.example' },
      { t: 'out', d: `${CLAUDE_URL}\r\n` }, { t: 'url', href: CLAUDE_URL, host: 'claude.ai' }, { t: 'out', d: 'Login successful.\r\n' }],
    exit: { code: 0, reason: 'done' },
  } });
  // The row still names the login and reads signed out, as a page read just before the end would see it; the status event carries the new row.
  r.st.rows.claude = provider('claude', { loginId: LOGIN_ID });
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await d.click(await need(d, '[data-cli-row="claude"]', 'claude row'));
    assert.equal(d.q('[data-cli-row="claude"] [data-cli-status]')?.textContent, 'Not signed in');
    await d.click(await need(d, '[data-cli-signin]', 'Show sign-in'));
    await soon(d, () => d.q('[data-cli-exit]')?.getAttribute('data-cli-exit') === 'done', 'the finished login reads as done');
    const sent = r.st.attaches[0].map((e) => [e.id, e.ev.t]);
    // Logged: five events (ids 1–5), exit 6, status 7. The attach re-sends the latest url and the replay with fresh ids 8 and 9.
    assert.deepEqual(sent, [[8, 'url'], [9, 'out'], [6, 'exit'], [7, 'status']], `order url, replay out, exit, status (${JSON.stringify(sent)})`);
    assert.equal(r.st.attaches[0][0].ev.href, CLAUDE_URL, 'only the latest url is re-sent');
    assert.equal(r.st.attaches[0][1].ev.replay, true, 'the out is the replay');
    assert.equal(termText(), `Not this one: ${EVIL_URL}\r\n${CLAUDE_URL}\r\nLogin successful.\r\n`, 'the replay is written once');
    await soon(d, () => d.q('[data-cli-row="claude"] [data-cli-status]')?.textContent === 'Signed in as s…@gmail.com', 'the status event updates the row');
    assert.equal(d.q('[data-cli-exit]').textContent, 'Signed in.');
    assert.equal(has(d, '[data-cli-open-page]'), false, 'no Open sign-in page once the login has ended');
  });
});

test('#335 review: a link in the program output (OSC 8) opens only an allowed sign-in address; any other host does nothing', async () => {
  const r = runner();
  await withDom(server, { hash: '#/ai', handler: r.handler }, async (d) => {
    await openPane(d);
    await openSheet(d);
    await soon(d, () => termText().includes('Paste code here'), 'prompt shown');
    const handler = globalThis.__fakeXterm?.options?.linkHandler;
    assert.equal(typeof handler?.activate, 'function', 'the terminal has its own link handler (xterm otherwise opens any http(s) link)');
    const opened = [];
    d.w.open = (...a) => { opened.push(a); return null; };
    for (const uri of [EVIL_URL, 'https://evil.example/', 'http://claude.ai/x', 'https://claude.ai.evil.example/x', 'javascript:alert(1)', 'https://user@claude.ai/x']) {
      handler.activate(new d.w.MouseEvent('click'), uri);
    }
    assert.deepEqual(opened, [], 'no address outside the four sign-in hosts is opened');
    handler.activate(new d.w.MouseEvent('click'), CLAUDE_URL);
    assert.equal(opened.length, 1, 'an allowed sign-in address opens');
    assert.equal(opened[0][0], CLAUDE_URL);
    assert.equal(opened[0][1], '_blank');
    assert.match(String(opened[0][2]), /noopener/);
  });
});

test('#335 review: when one input piece fails (not 409), the rest of that paste is not sent; typing afterwards still goes through', async () => {
  await withDom(server, { hash: '#/ai', handler: runner().handler }, async (d) => {
    const { CliInputPump } = await d.ssr('/src/v2/lib/cli-provider-status.ts');
    const sent = [];
    const failures = [];
    let fail = 1; // the second piece fails
    const pump = new CliInputPump(async (piece) => {
      sent.push(piece);
      if (sent.length - 1 === fail) { const e = new Error('boom'); e.code = 'busy'; e.status = 503; throw e; }
    }, (e) => failures.push(e));
    pump.push('a'.repeat(4000) + 'b'.repeat(4000) + 'c'.repeat(4000) + 'TAIL');
    await soon(d, () => failures.length === 1, 'the failure is reported once');
    await d.settle(50);
    assert.equal(sent.length, 2, `nothing after the failed piece is sent (${sent.map((s) => s.length)})`);
    assert.equal(sent.join('').includes('TAIL'), false, 'the end of the paste never arrives without its middle');
    fail = -1;
    pump.push('next');
    await soon(d, () => sent.at(-1) === 'next', 'what is typed after the failure is sent');
  });
});
