'use strict';
// The Diary talk through the whole way: the real chat handler with the real signed headers, the real Diary service in its own
// process with the switches as they are live (its Rust half beside it), a made-up model, a made-up account and days.
// Runs where the service can: DIARY_SERVICE_PYTHON (an interpreter with its packages), DIARY_RUST_SERVER_BIN, TENANT_ASSERTION_BIN.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path'), http = require('node:http'), crypto = require('node:crypto');
const { spawn } = require('node:child_process');
const { EventEmitter, once } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createDiary } = require('./diary.cjs');
const { fetchJson } = require('./http.cjs');

const PYTHON = process.env.DIARY_SERVICE_PYTHON;
const USER = '99999999-9999-4999-8999-999999999999';
const OTHER = '88888888-8888-4888-8888-888888888888'; // the account whose writes the Rust half has, when it isn't this one
/** With and without an index file (without one the Rust half really answers itself), for an account of the Rust half and for one that isn't. */
const WAYS = [true, false].flatMap((rust) => [true, false].map((index) => ({ index, rust, name: `index file ${index ? 'on' : 'off'}, ${rust ? 'writes through the Rust half' : 'writes through Python'}` })));
const RUST_ROUTES = ['/api/health', '/api/files', '/api/storage-status', '/api/workspace-export', '/api/external-sources'];
const ANSWER = 'You forgot to eat because the work had you. That is one thing, not two, and it belongs to the good day.';
const NOTE = 'The good day and the forgotten meal are probably the same thing: he was absorbed, not careless.';
const sleep = (ms) => new Promise((r) => { setTimeout(r, ms); });

async function madeUpModel(t) {
  const m = { fail: false };
  const server = http.createServer(async (req, res) => {
    let raw = ''; for await (const c of req) raw += c;
    const say = (body, status = 200) => { res.writeHead(status, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(body)); };
    if (req.method === 'GET') return say({ data: [{ id: 'made-up', status: { value: 'loaded' } }] });
    const body = JSON.parse(raw);
    if (req.url.endsWith('/embeddings')) return say({ data: [].concat(body.input).map((text, index) => ({ index, embedding: [...crypto.createHash('sha512').update(text).digest()].map((b) => b / 255) })) });
    if (m.fail) return say({ error: 'made-up failure' }, 400);
    const text = body.messages.at(-1).content.startsWith('A person wrote in their diary, and') ? NOTE : ANSWER;
    if (!body.stream) return say({ choices: [{ message: { content: text }, finish_reason: 'stop' }] });
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    for (const piece of text.match(/.{1,12}/gs)) res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: piece } }] })}\n\n`);
    res.end(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: 'stop' }] })}\n\ndata: [DONE]\n\n`);
  });
  server.listen(0, '127.0.0.1'); await once(server, 'listening'); t.after(() => { server.closeAllConnections(); server.close(); });
  return Object.assign(m, { url: `http://127.0.0.1:${server.address().port}/v1` });
}
async function freePort() { const s = http.createServer(); s.listen(0, '127.0.0.1'); await once(s, 'listening'); const { port } = s.address(); s.close(); await once(s, 'close'); return port; }

const SKIP = { skip: PYTHON ? false : 'DIARY_SERVICE_PYTHON is not set', timeout: 110_000 };
const shape = (r) => r.events.filter((e) => !['status', 'delta', 'answer'].includes(e.type)).map((e) => e.part || e.type);

/** The app's half and the service with the switches as they are live, for one made-up account on `storage`. */
async function live(t, { index, rust }, storage = { kind: 'local' }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'diary-live-')); const model = await madeUpModel(t); const port = await freePort();
  fs.mkdirSync(path.join(dir, 'state')); fs.mkdirSync(path.join(dir, 'app'));
  const key = 'made-up-tenant-key-0123456789abcdef0123456789'; const token = 'made-up-token';
  fs.writeFileSync(path.join(dir, 'config.yaml'), JSON.stringify({
    corpus: { backend: 'local', root: '', monthly_prefix: '', entry_layout: 'daily', entries_prefix: 'Entries', index_enabled: index, month_file_template: '{year}-{month02}.md', index_file: 'INDEX.md', local: { root: path.join(dir, 'default') } },
    retrieval: { db_path: path.join(dir, 'state', 'index.db') }, context: {}, ui: { auth_token: token },
    llm: { base_url: model.url, chat_model: 'made-up', embed_model: 'made-up', max_retries: 1, aux: { base_url: model.url, model: 'made-up' } },
  }));
  const service = spawn(PYTHON, ['-m', 'tests.serve_live'], { cwd: path.resolve(__dirname, '../../services/diary'), stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, DIARY_CONFIG: path.join(dir, 'config.yaml'), DIARY_PORT: String(port), DIARY_TENANT_KEY: key, DIARY_AUTH_TOKEN: token,
      DIARY_RUST_ANSWER: 'on', DIARY_RUST_INDEX: 'on', DIARY_RUST_WRITES: rust ? USER : OTHER, DIARY_RUST_ROUTES: RUST_ROUTES.join(',') } });
  let out = ''; service.stdout.on('data', (d) => { out += d; }); service.stderr.on('data', (d) => { out += d; });
  t.after(async () => { if (service.exitCode === null) { service.kill('SIGTERM'); await Promise.race([once(service, 'exit'), sleep(8000)]); if (service.exitCode === null) service.kill('SIGKILL'); } fs.rmSync(dir, { recursive: true, force: true }); });
  /** Which half answered the last request to an address; Python when the Rust half was not asked. */
  const by = (method, at) => out.split('\n').filter((l) => l.startsWith(`ANSWERED ${method} ${at} `)).at(-1)?.split(' ')[3] || 'python';

  const DIARY_BASE = `http://127.0.0.1:${port}`; const user = { id: USER, role: 'member' }; const authn = { user, session: { id: 's' }, legacy: false };
  const workspace = { userId: USER, dir: path.join(dir, 'app') }; const requestScope = { getStore: () => ({ workspace, authn }) };
  const authService = { diaryEnabled: () => true, audit() {}, getStorage: () => storage };
  const diary = createDiary({ fs, path, fetchJson, DIARY_BASE, DIARY_TOKEN: token, DIARY_TENANT_KEY: key, DIARY_SOURCE: 'sidecar', requestScope, authService, endpointApproved: () => true });
  const never = (name) => () => { throw new Error(`${name} must not be used for the Diary`); };
  const before = process.env.NOEVIA_DIARY_TALK; process.env.NOEVIA_DIARY_TALK = '1'; t.after(() => { if (before === undefined) delete process.env.NOEVIA_DIARY_TALK; else process.env.NOEVIA_DIARY_TALK = before; });
  const { handleChat } = createChatHandler({
    fetch, fs, path, crypto, DIARY_BASE, diaryHeaders: diary.diaryHeaders, diaryStorageRetry: diary.withStorageCredential, currentWorkspace: () => workspace, requestScope, authService,
    modelManager: { listModels: async () => ({ ok: true, body: { data: [{ id: 'made-up' }] } }) }, diaryExtras: require('./diary-extras.cjs'),
    json: (res, status, body) => { res.refused = { status, body }; res.end(); },
    getProvider: never('getProvider'), getProject: never('getProject'), autoRoles: never('autoRoles'), resolveTools: never('resolveTools'), classifyFastOrSmart: never('classifyFastOrSmart'),
    createToolExchange() {}, reasoningEffort: {}, toolPolicy: { mode: () => 'allow' }, isWriteTool: () => false, visionDescriptions: new Map(), DEFAULT_TOOLBOXES: [], routingModes: {}, rag: {}, prefill: {},
  });
  const ask = async (body) => {
    const res = Object.assign(new EventEmitter(), { events: [], destroyed: false, writableEnded: false, writeHead() {}, write(l) { if (l.startsWith('data: ')) this.events.push(JSON.parse(l.slice(6))); return true; }, end() { this.writableEnded = true; } });
    await handleChat({}, res, { spaceId: 'diary', save: 'words-first', ...body }, authn); return res;
  };
  const get = (at) => diary.diaryFetchJson(`${DIARY_BASE}${at}`);

  // Up, and its Rust half answers: /api/health as the service's own check asks it, without an account.
  for (let i = 0; i < 300 && by('GET', '/api/health') !== 'rust'; i++) { await fetch(`${DIARY_BASE}/api/health`, { headers: diary.serviceHeaders() }).then((r) => r.text(), () => {}); assert.equal(service.exitCode, null, out.slice(-2000)); await sleep(100); }
  assert.equal(by('GET', '/api/health'), 'rust', [...new Set(out.split('\n'))].join('\n').slice(-2000));
  const now = () => { const d = new Date(), off = -d.getTimezoneOffset(), two = (n) => String(n).padStart(2, '0'); const time = new Date(d.getTime() + off * 60_000).toISOString().slice(0, 19); return { entryDay: time.slice(0, 10), entryTime: `${time}${off < 0 ? '-' : '+'}${two(Math.floor(Math.abs(off) / 60))}:${two(Math.abs(off) % 60)}` }; };
  return { dir, workspace, model, diary, ask, get, by, now, base: DIARY_BASE, out: () => out };
}

for (const way of WAYS) test(`the Diary talk, from the app to the file and back, with the service as it is live, ${way.name}`, SKIP, async (t) => {
  const { dir, workspace, model, diary, ask, get, by, now, base: DIARY_BASE, out: said } = await live(t, way);
  assert.equal((await get('/api/health')).body.words_first, undefined);
  assert.deepEqual((await ask({ probe: true })).refused, { status: 200, body: { wordsFirst: true, wordsRoute: false } });

  const { entryDay, entryTime } = now(); const month = entryDay.slice(0, 7);
  const ids = [1, 2, 3].map(() => crypto.randomUUID()); const texts = ['I worked all day, but I forgot to eat.', '  two lines\n\nand a wave 🌊', 'the model is away now'];
  for (const n of [0, 1]) { const r = await ask({ exchangeId: ids[n], entryDay, entryTime, message: texts[n] }); assert.deepEqual(shape(r), ['words', 'answered', 'summary', 'done'], JSON.stringify(r.events.slice(-3)) + JSON.stringify(r.refused || '') + said().slice(-1500)); }
  model.fail = true; assert.deepEqual(shape(await ask({ exchangeId: ids[2], entryDay, entryTime, message: texts[2] })), ['words', 'answer_failed', 'done']); model.fail = false;

  // What the page reads (/api/diary/today asks this), an entry without a summary too.
  const day = await get(`/api/day?month=${month}`);
  for (const [n, text] of texts.entries()) { assert.equal(day.body.log.split(`**Me:** ${text}\n\n**Assistant:** ${n < 2 ? NOTE : ''}\n\n<!-- xid:${ids[n]} -->`).length, 2, day.body.log); }
  assert.equal(day.body.log.includes(ANSWER), false);
  const d = new Date(`${entryDay}T12:00:00Z`); const monthName = d.toLocaleString('en-US', { month: 'long', timeZone: 'UTC' });
  const own = await diary.diaryFetchJson(`${DIARY_BASE}/api/file`, { method: 'POST', body: JSON.stringify({ path: `Entries/${d.getUTCFullYear()}/${monthName}/${monthName} ${d.getUTCDate()}, ${d.getUTCFullYear()}.md` }) });
  assert.ok(own.ok && day.body.log.includes(own.body.content.trim()), `the page reads the file as it is\n${JSON.stringify(own.body)}\n${day.body.log}`);

  // An edit is the Rust half's write; the answer asked for again is given the words as they stand now.
  const hash = (await ask({ entryDay, read: true })).refused.body.exchanges.find((e) => e.id === ids[2]).words.hash;
  const edit = await diary.diaryFetchJson(`${DIARY_BASE}/api/entries/edit`, { method: 'POST', body: JSON.stringify({ xid: ids[2], me: 'the model is back', assistant: '', month, base_hash: hash }) });
  const editedBy = by('POST', '/api/entries/edit'); assert.equal(edit.status, 200, JSON.stringify(edit.body));
  assert.deepEqual(shape(await ask({ exchangeId: ids[2], entryDay, entryTime, message: texts[2] })), ['words', 'answered', 'summary', 'done']);
  const all = (await ask({ entryDay, read: true })).refused.body.exchanges;
  assert.deepEqual([all.length, all[2].corrected, all.every((e) => e.content === ANSWER && e.summary.state === 'saved')], [3, 'the model is back', true]);
  // The whole answer: in the records, in no file of the service (its Rust half included), in no log.
  const files = fs.readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => path.join(e.parentPath, e.name));
  assert.deepEqual(files.filter((f) => !f.startsWith(path.join(workspace.dir, 'diary-conversations') + path.sep) && fs.readFileSync(f).includes(ANSWER)), []);
  assert.equal(said().includes(ANSWER), false);
  // Six at the same moment: every one is saved once, whatever the service had to refuse in between.
  const many = await Promise.all([1, 2, 3, 4, 5, 6].map(async (n) => { const id = crypto.randomUUID(); return [n, id, await ask({ exchangeId: id, entryDay, entryTime, message: `at once ${n}` })]; }));
  assert.deepEqual(many.map(([, , r]) => shape(r)), many.map(() => ['words', 'answered', 'summary', 'done']), JSON.stringify(many.map(([, , r]) => r.events.at(-2))));
  const after = (await get(`/api/day?month=${month}`)).body.log; assert.deepEqual(many.map(([n]) => after.split(`at once ${n}\n`).length), many.map(() => 2));
  // Taken off the list: the page of before reads his words and the summaries from the file, and the old way of writing goes on.
  process.env.NOEVIA_DIARY_TALK = OTHER; assert.equal((await ask({ entryDay, read: true })).refused.body.code, 'off');
  const old = (await get(`/api/day?month=${month}`)).body.log; assert.equal(old, after); assert.ok(old.includes(`**Me:** ${texts[0]}\n\n**Assistant:** ${NOTE}`));
  const more = await diary.diaryFetchJson(`${DIARY_BASE}/api/entries/append`, { method: 'POST', body: JSON.stringify({ text: 'written the old way', requestId: crypto.randomUUID(), entryTime: now().entryTime }) }); assert.equal(more.ok, true, JSON.stringify(more.body));
  const both = (await get(`/api/day?month=${month}`)).body.log; assert.ok(both.includes('written the old way') && both.includes(`**Me:** ${texts[0]}`)); process.env.NOEVIA_DIARY_TALK = USER;
  for (const at of ['/api/months', '/api/files', '/api/storage-status']) assert.equal((await get(at)).ok, true, at);
  t.diagnostic(`answered by: ${JSON.stringify({ health: by('GET', '/api/health'), 'words/answer/summary': by('POST', '/api/entries/words'), known: by('GET', '/api/entries/words'), day: by('GET', '/api/day'), months: by('GET', '/api/months'), files: by('GET', '/api/files'), file: by('POST', '/api/file'), status: by('GET', '/api/storage-status'), edit: editedBy })}`);
});

/** A storage of the person's own: just enough WebDAV for the Diary, in memory, with ETags. */
async function madeUpStorage(t) {
  const files = new Map(); const dirs = new Set(['/']); let tag = 0;
  const server = http.createServer(async (req, res) => {
    const chunks = []; for await (const c of req) chunks.push(c);
    const at = decodeURIComponent(new URL(req.url, 'http://x').pathname).replace(/(.)\/$/, '$1'); const file = files.get(at); const end = (status, headers = {}, body = '') => { res.writeHead(status, headers); res.end(body); };
    if (req.method === 'PROPFIND') {
      if (!file && !dirs.has(at)) return end(404);
      const kids = dirs.has(at) && req.headers.depth !== '0' ? [...dirs, ...files.keys()].filter((p) => p !== at && path.posix.dirname(p) === at) : [];
      const one = (p) => { const f = files.get(p); return `<d:response><d:href>${encodeURI(p)}${f ? '' : '/'}</d:href><d:propstat><d:prop>${f ? `<d:resourcetype/><d:getetag>"${f.tag}"</d:getetag><d:getcontentlength>${f.data.length}</d:getcontentlength>` : '<d:resourcetype><d:collection/></d:resourcetype>'}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`; };
      return end(207, { 'Content-Type': 'application/xml' }, `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">${[at, ...kids].map(one).join('')}</d:multistatus>`);
    }
    if (req.method === 'MKCOL') { if (dirs.has(at)) return end(405); if (!dirs.has(path.posix.dirname(at))) return end(409); dirs.add(at); return end(201); }
    if (req.method === 'PUT') {
      if ((req.headers['if-none-match'] === '*' && file) || (req.headers['if-match'] && req.headers['if-match'] !== `"${file?.tag}"`)) return end(412);
      if (!dirs.has(path.posix.dirname(at))) return end(409);
      files.set(at, { data: Buffer.concat(chunks), tag: ++tag }); return end(file ? 204 : 201, { ETag: `"${tag}"` });
    }
    if (!file) return end(404);
    return end(200, { ETag: `"${file.tag}"`, 'Content-Length': file.data.length }, req.method === 'HEAD' ? '' : file.data);
  });
  server.listen(0, '127.0.0.1'); await once(server, 'listening'); t.after(() => { server.closeAllConnections(); server.close(); });
  return { files, url: `http://127.0.0.1:${server.address().port}`, text: () => [...files].filter(([p]) => p.endsWith('.md')).map(([, f]) => f.data.toString()).join('\n') };
}

for (const way of WAYS) test(`three messages in a row on a storage of the person's own, with the service as it is live, ${way.name}`, SKIP, async (t) => {
  const dav = await madeUpStorage(t); const a = await live(t, way, { kind: 'nextcloud', baseUrl: dav.url, username: 'made-up', secret: 'made-up', corpusRoot: '' });
  assert.deepEqual((await a.ask({ probe: true })).refused.body, { wordsFirst: true, wordsRoute: false });
  const texts = ['first', 'second\n\nwith a gap', 'third'];
  for (const message of texts) { const r = await a.ask({ exchangeId: crypto.randomUUID(), ...a.now(), message }); assert.deepEqual(shape(r), ['words', 'answered', 'summary', 'done'], JSON.stringify(r.events.slice(-3)) + JSON.stringify(r.refused || '') + a.out().slice(-1500)); }
  const kept = dav.text(); for (const text of texts) assert.equal(kept.split(`**Me:** ${text}\n\n**Assistant:** ${NOTE}\n`).length, 2, kept);
  assert.equal(kept.includes(ANSWER), false);
});

for (const way of WAYS) test(`a day with a page of its own is read whole, right after a message and once the index is quiet, ${way.name}`, SKIP, async (t) => {
  const a = await live(t, way); const { entryDay, entryTime } = a.now(); const month = entryDay.slice(0, 7); const PAGE = 'What he wrote on the page of the day.';
  await a.get('/api/storage-status');
  const put = await a.diary.diaryFetchJson(`${a.base}/api/file`, { method: 'PUT', body: JSON.stringify({ path: `Entries/${entryDay}.md`, content: `# ${entryDay}\n\n${PAGE}\n`, version: null }) }); assert.equal(put.ok, true, JSON.stringify(put));
  assert.equal(shape(await a.ask({ exchangeId: crypto.randomUUID(), entryDay, entryTime, message: 'and in the talk' })).at(-1), 'done');
  const seen = [];
  for (const wait of [0, 1000, 3000]) { await sleep(wait); const log = (await a.get(`/api/day?month=${month}`)).body.log; seen.push([log.includes(PAGE), log.includes('and in the talk')]); }
  assert.deepEqual(seen, [[true, true], [true, true], [true, true]]);
  assert.ok((await a.get('/api/months')).body.months.some((m) => m.id === month));
});
