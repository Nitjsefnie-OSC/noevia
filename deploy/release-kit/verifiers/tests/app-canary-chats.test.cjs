"use strict";
// noevia#4716: app-canary.cjs deletes exactly the project chats it made, also when it fails halfway. A made-up app on loopback.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { ownChats } = require("../app-canary-lib.cjs");

/** An app whose QA project already holds somebody's chat; `turn(n, res)` answers the nth chat turn. */
async function app(turn) {
  const st = { chats: [{ id: "p-1-older" }], turns: 0, deleted: [], refuse: 0 };
  const server = http.createServer(async (req, res) => {
    let text = "";
    for await (const c of req) text += c;
    const body = text ? JSON.parse(text) : {};
    const send = (code, v) => { res.writeHead(code, { "content-type": "application/json" }); res.end(JSON.stringify(v)); };
    const del = /^\/api\/projects\/p1\/chats\/(.+)$/.exec(req.url);
    if (req.url === "/metrics") return res.end('te_request_count{method="batch"} 1\n');
    if (req.url === "/v1/embeddings") return send(200, { data: [{ embedding: [1] }] });
    if (req.url === "/api/workspace") return send(200, { projects: [{ id: "p1", name: "QA engine1 canary", assets: [{ id: "i", name: "qa-engine1-red.png" }], chats: st.chats }] });
    if (req.url === "/api/projects/p1/chats" && req.method === "POST") { st.chats.push(...body.chats); return send(200, { ok: true }); }
    if (del && req.method === "DELETE") {
      if (st.refuse-- > 0) return send(503, {});
      st.deleted.push(del[1]);
      st.chats = st.chats.filter((c) => c.id !== del[1]);
      return send(200, { ok: true });
    }
    if (req.url === "/api/chat") {
      // As the server does: a project turn without a chat id makes one.
      if (!body.chatId) st.chats.push({ id: `p-server-${st.turns}` });
      return turn(++st.turns, res);
    }
    return send(200, {});
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { st, url: `http://127.0.0.1:${server.address().port}`, close: () => { server.closeAllConnections(); server.close(); } };
}

const done = (res) => { res.writeHead(200, { "content-type": "text/event-stream" }); res.end('data: {"type":"delta","text":"no"}\n\ndata: {"type":"done"}\n\n'); };

async function canary(a, onTurn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "qa-canary-"));
  const env = path.join(dir, "a.env");
  fs.writeFileSync(env, "QA_MEMBER_USER=qa\nQA_MEMBER_PASSWORD=synthetic\n");
  // The log check runs `docker`: a stand-in that finds nothing.
  fs.writeFileSync(path.join(dir, "docker"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  const child = spawn(process.execPath, [path.join(__dirname, "../app-canary.cjs"), "--base-url", a.url, "--accounts-env", env, "--tei-url", a.url, "--embed-url", a.url],
    { env: { ...process.env, PATH: `${dir}:${process.env.PATH}` } });
  onTurn?.(child);
  let out = "";
  child.stdout.on("data", (d) => { out += d; });
  const code = await new Promise((r) => child.once("exit", r));
  fs.rmSync(dir, { recursive: true, force: true });
  a.close();
  return { code, line: out.trim() ? JSON.parse(out.trim().split("\n").pop()) : null };
}

test("a whole run leaves the project as it found it", async () => {
  const a = await app((_n, res) => done(res));
  const { code, line } = await canary(a);
  assert.equal(code, 1, "the made-up answers are wrong");
  assert.equal(a.st.turns, 9);
  assert.deepEqual(line.chats, { made: 9, left: 0 });
  assert.deepEqual(a.st.chats, [{ id: "p-1-older" }]);
  assert.equal(new Set(a.st.deleted).size, 9);
});

test("a run that breaks off halfway deletes what it had made", async () => {
  const a = await app((n, res) => (n < 3 ? done(res) : res.destroy()));
  const { code, line } = await canary(a);
  assert.equal(code, 1);
  assert.equal(line.app, "FAIL");
  assert.deepEqual(line.chats, { made: 3, left: 0 });
  assert.deepEqual(a.st.chats, [{ id: "p-1-older" }]);
});

test("a run that is told to stop deletes them too", async () => {
  let child;
  const a = await app((_n, _res) => child.kill("SIGTERM"));
  const { code } = await canary(a, (c) => { child = c; });
  assert.equal(code, 1);
  assert.deepEqual(a.st.chats, [{ id: "p-1-older" }]);
});

test("a refused delete is tried again, and one that stays is counted", async () => {
  const calls = [];
  const s = (refusals) => ({ call: async (m, p) => { calls.push([m, p]); return { st: m === "DELETE" && refusals-- > 0 ? 503 : 200 }; } });
  const twice = ownChats(s(2), "p1", async () => {});
  await twice.make();
  assert.deepEqual(await twice.remove(), { made: 1, left: 0 });
  const never = ownChats(s(99), "p1", async () => {});
  const id = await never.make();
  assert.deepEqual(await never.remove(), { made: 1, left: 1 });
  assert.ok(calls.filter(([m]) => m === "DELETE").slice(3).every(([, p]) => p === `/api/projects/p1/chats/${id}`));
});
