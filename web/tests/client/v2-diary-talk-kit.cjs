'use strict';
// Not a test file. The tests stand in v2-diary-talk*.test.cjs, in several files because one file may run for two minutes at most.
// What the tests of the Diary's conversation share: the page (src/v2/surfaces/DiaryTalk.tsx, data/diary-talk.ts, lib/diary-talk.ts) against a played server (qa/diary-talk-play.cjs).
// Above all: words he has sent are never gone from the page, whatever breaks and in whatever order; and "Saved" is there only after the server said so. Made-up text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { world } = require('./v2-diary-world.cjs');
const { play, line, longDate } = require('../../qa/diary-talk-play.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const onPage = (options, fn) => withDom(server, options, fn);

const pad = (n) => String(n).padStart(2, '0');
const localDay = (d = new Date()) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const shift = (day, n) => { const d = new Date(`${day}T12:00:00Z`); d.setUTCDate(d.getUTCDate() + n); return d.toISOString().slice(0, 10); };
const gate = () => { let open; const wait = new Promise((r) => { open = r; }); return { wait, open }; };

function answerOf(p, net) {
  return async (url, method, body) => {
    if (net.down) throw new TypeError('Failed to fetch');
    if (net.status && url === '/api/chat' && !body.probe) return json({ error: 'x', code: net.code }, net.status);
    const out = p.handle(url, method, body);
    if (!out) return net.rest(url, method, body);
    if (!out.events) return json(out.json, out.status);
    const text = new TextEncoder();
    return new Response(new ReadableStream({ async start(c) { for await (const ev of out.events) c.enqueue(text.encode(line(ev))); c.close(); } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
  };
}

/** The Diary on screen. `reload()` is what a reload leaves: the tab's storage. `device()` is another device: nothing of this tab. */
async function diary(p, fn, { net = {}, language, start } = {}) {
  net.rest = world({ files: {} }).handler;
  await onPage({ hash: '#/diary', handler: answerOf(p, net), ...(language ? { language } : {}) }, async (dom) => {
    const { DiarySurface } = await dom.ssr('/src/v2/surfaces/Diary.tsx');
    const data = await dom.ssr('/src/v2/data/diary-talk.ts');
    (await dom.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    // What a test with a refused storage left in the page's memory would be the next one's waiting words.
    { const { safeSession } = await dom.ssr('/src/shared/safe-storage.ts'); for (const key of safeSession.keys()) safeSession.remove(key); }
    data.forgetTalks();
    if (start) start(dom);
    let key = 0;
    const show = async () => { await dom.mount(dom.React.createElement(DiarySurface, { key: ++key })); };
    const box = () => dom.q('.composer textarea');
    const sent = () => dom.requests.filter((r) => r.url === '/api/chat' && !r.body.probe && !r.body.stop && !r.body.read).map((r) => r.body);
    const t = { ...dom, data, net, box, sent, show,
      bubbles: () => dom.qa('[data-turn] .msg-u').map((n) => n.textContent),
      answers: () => dom.qa('[data-role=assistant]').map((n) => n.textContent),
      ready: (what = 'the box') => dom.waitFor(() => box(), { what }),
      write: async (words) => { await dom.setValue(box(), words); await dom.click(dom.q('.composer [data-control=send], .composer button[type=submit]') ?? dom.qa('.composer button').at(-1)); },
      reload: async () => { await dom.mount(null); data.forgetTalks(); await show(); },
      device: async () => { await dom.mount(null); data.forgetTalks(); dom.w.sessionStorage.clear(); await show(); },
    };
    await show();
    await t.ready();
    await fn(t);
    await dom.mount(null); data.forgetTalks();
  });
}
const saved = (t) => t.q('[data-saved]');

const say = (t) => t.text().replace(/\s+/g, ' ');
const yest = () => shift(localDay(), -1);
const ID1 = '00000000-0000-4000-8000-000000000001';
const OID = '11111111-1111-4111-8111-111111111111';
const box1 = (day, words, extra = {}) => JSON.stringify([{ id: OID, day, words, at: 1, entryTime: `${day}T21:00:00+00:00`, state: 'unsaved', code: 'offline', ...extra }]);
const failRec = (p, id, code) => { const r = p.st.records.get(id); r.words = { state: 'failed', code }; r.state = 'failed'; };

module.exports = { pad, localDay, shift, gate, answerOf, diary, saved, say, yest, ID1, OID, box1, failRec, onPage, json, world, play, longDate };
