// The sidecar's local API over a unix socket, with a fake turn: input checks, one turn at a time, the token file is
// gone after the turn, and a client that leaves cancels the turn.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, existsSync, statSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { makeServer, checkedConfigContent } from "../src/server.mjs";

const PROXY = "http://127.0.0.1:3128";
const TOOLS = ["mcp__noevia__search_pages", "mcp__noevia__read_page"];
const goodConfig = (extra = {}) => JSON.stringify({ mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:18090/mcp", headers: { authorization: "Bearer tok_synthetic_1" }, ...extra } } });

function setup(run, opts = {}) {
  const root = mkdtempSync(join(tmpdir(), "sidecar-srv-"));
  const home = join(root, "home"), tmp = join(root, "tmp");
  for (const d of [home, tmp]) mkdirSync(d, { recursive: true, mode: 0o700 });
  const socket = join(root, "s.sock");
  const server = makeServer({ home, tmp, cwd: home, binary: undefined, proxy: PROXY, run, ...opts });
  return new Promise((resolve) => server.listen(socket, () => resolve({ server, socket, home, tmp })));
}
function call(socket, method, path, body) {
  return new Promise((resolve, reject) => {
    const req = request({ socketPath: socket, method, path, headers: { "content-type": "application/json" } }, (res) => {
      let text = ""; res.on("data", (c) => (text += c)); res.on("end", () => resolve({ status: res.statusCode, text }));
    });
    req.on("error", reject);
    if (body !== undefined) req.write(JSON.stringify(body));
    req.end();
  });
}

test("health, status without a binary, and unknown paths", async () => {
  const s = await setup(async function* () {});
  assert.equal((await call(s.socket, "GET", "/health")).status, 200);
  const st = JSON.parse((await call(s.socket, "GET", "/login/status")).text);
  assert.deepEqual(st, { cli: "claude", installed: false, loggedIn: false });
  assert.equal((await call(s.socket, "GET", "/nope")).status, 404);
  s.server.close();
});

test("a turn streams NDJSON and the per-turn token file is deleted afterwards", async () => {
  const seen = [];
  const s = await setup(async function* (args) { seen.push(args); yield { type: "text", text: "a" }; yield { type: "result", ok: true, usage: {} }; });
  const cfg = join(s.tmp, "mcp.json"); writeFileSync(cfg, goodConfig(), { mode: 0o600 });
  const r = await call(s.socket, "POST", "/turn", { prompt: "hi", model: "m1", effort: "low", mcpConfigFile: cfg, allowedTools: TOOLS });
  assert.equal(r.status, 200);
  assert.deepEqual(r.text.trim().split("\n").map((l) => JSON.parse(l).type), ["text", "result"]);
  assert.equal(seen[0].mcpConfigFile, cfg);
  assert.deepEqual(seen[0].allowedTools, TOOLS);
  assert.equal(seen[0].noProxy, "127.0.0.1", "the MCP host is reached directly, not through the proxy");
  assert.equal(existsSync(cfg), false, "the token file must be gone after the turn");
  s.server.close();
});

test("bad input is refused before anything runs", async () => {
  let ran = false;
  const s = await setup(async function* () { ran = true; });
  for (const body of [{}, { prompt: "" }, { prompt: "x", model: "a b;c" }, { prompt: "x", model: "--dangerously-skip-permissions" }, { prompt: "x", model: "-m" }, { prompt: "x", effort: "turbo" }, { prompt: "x", mcpConfigFile: "/etc/passwd" }]) {
    assert.equal((await call(s.socket, "POST", "/turn", body)).status, 400, JSON.stringify(body));
  }
  assert.equal(ran, false);
  s.server.close();
});

test("the prompt cap is on the prompt itself: one at the limit with every byte JSON-escaped is taken, one more is refused", async () => {
  const seen = [];
  const s = await setup(async function* (args) { seen.push(args.prompt.length); yield { type: "result", ok: true, usage: {} }; });
  const at = "\u0001".repeat(200 * 1024);
  assert.ok(JSON.stringify({ prompt: at }).length >= 6 * at.length, "every byte escaped");
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: at })).status, 200);
  assert.deepEqual(seen, [at.length]);
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: at + "x" })).status, 400);
  assert.equal(seen.length, 1, "the refused one never ran");
  s.server.close();
});

test("a second turn while one runs is refused (busy), and cancel ends the first", async () => {
  let release;
  const gate = new Promise((r) => (release = r));
  const s = await setup(async function* ({ abort }) { yield { type: "text", text: "go" }; await Promise.race([gate, new Promise((r) => abort.signal.addEventListener("abort", r))]); yield { type: "error", kind: "failed", message: "x" }; });
  const first = call(s.socket, "POST", "/turn", { prompt: "one" });
  await new Promise((r) => setTimeout(r, 100));
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: "two" })).status, 409);
  assert.equal((await call(s.socket, "POST", "/turn/cancel")).status, 200);
  const r = await first;
  assert.equal(r.status, 200);
  release();
  s.server.close();
});

test("two turns that arrive together: exactly one runs, the other is busy (the slot is taken before the body is read)", async () => {
  let runs = 0;
  let release;
  const hold = new Promise((r) => (release = r));
  const s = await setup(async function* () { runs += 1; yield { type: "text", text: "x" }; await hold; yield { type: "result", ok: true, usage: {} }; });
  const [a, b] = await Promise.all([call(s.socket, "POST", "/turn", { prompt: "one" }), call(s.socket, "POST", "/turn", { prompt: "two" }).then((r) => { release(); return r; })]);
  assert.deepEqual([a.status, b.status].sort(), [200, 409]);
  assert.equal(runs, 1);
  // The slot is free again afterwards.
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: "three" })).status, 200);
  s.server.close();
});

test("a refused request leaves no token file behind (400 and 409 paths), and never touches the running turn's file", async () => {
  let release;
  const hold = new Promise((r) => (release = r));
  const s = await setup(async function* () { yield { type: "text", text: "x" }; await hold; yield { type: "result", ok: true, usage: {} }; });
  const file = (n) => { const p = join(s.tmp, n); writeFileSync(p, goodConfig(), { mode: 0o600 }); return p; };
  for (const body of [{ prompt: "" }, { prompt: "x", model: "a b" }, { prompt: "x", effort: "turbo" }, { prompt: "x", allowedTools: "nope" }]) {
    const p = file("early.json");
    assert.equal((await call(s.socket, "POST", "/turn", { ...body, mcpConfigFile: p, allowedTools: body.allowedTools ?? TOOLS })).status, 400, JSON.stringify(body));
    assert.equal(existsSync(p), false, "token file left after a 400");
  }
  const running = file("running.json");
  const first = call(s.socket, "POST", "/turn", { prompt: "one", mcpConfigFile: running, allowedTools: TOOLS });
  await new Promise((r) => setTimeout(r, 100));
  const late = file("late.json");
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: "two", mcpConfigFile: late, allowedTools: TOOLS })).status, 409);
  assert.equal(existsSync(late), false, "token file left after a 409");
  // A request that names the running turn's own file must not delete it from under the turn.
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: "three", mcpConfigFile: running, allowedTools: TOOLS })).status, 409);
  assert.equal(existsSync(running), true, "the running turn's file was deleted by a refused request");
  release();
  await first;
  assert.equal(existsSync(running), false);
  s.server.close();
});

test("the MCP config content is checked: one http server named noevia on an allowed host, nothing else", () => {
  const root = mkdtempSync(join(tmpdir(), "sidecar-cfg-"));
  const check = (text, hosts) => { const p = join(root, "c.json"); writeFileSync(p, text, { mode: 0o600 }); return checkedConfigContent(p, hosts); };
  assert.equal(check(goodConfig()), "127.0.0.1");
  assert.equal(check(goodConfig(), ["192.0.2.5"]), null, "host not on the allow-list");
  assert.equal(check(JSON.stringify({ mcpServers: { noevia: { type: "http", url: "http://192.0.2.5:1/mcp" } } }), ["192.0.2.5"]), "192.0.2.5");
  const bad = [
    { mcpServers: { noevia: { command: "/bin/sh", args: ["-c", "id"] } } },
    { mcpServers: { noevia: { type: "stdio", command: "/bin/sh" } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", command: "/bin/sh" } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", env: { A: "b" } } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", headersHelper: "/bin/sh" } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", args: [] } } },
    { mcpServers: { other: { type: "http", url: "http://127.0.0.1:1/mcp" } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp" }, extra: { type: "http", url: "http://127.0.0.1:1/x" } } },
    { mcpServers: { noevia: { type: "http", url: "http://evil.example/mcp" } } },
    { mcpServers: { noevia: { type: "http", url: "http://user:pw@127.0.0.1:1/mcp" } } },
    { mcpServers: { noevia: { type: "http", url: "ftp://127.0.0.1/mcp" } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", headers: { "x-other": "1" } } } },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", headers: { authorization: "Basic abc" } } } },
    { mcpServers: {}, hooks: {} },
    { mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp" } }, apiKeyHelper: "/bin/sh" },
    [],
    "text",
    {},
  ];
  for (const cfg of bad) assert.equal(check(JSON.stringify(cfg)), null, JSON.stringify(cfg));
  assert.equal(check("not json"), null);
  assert.equal(check("x".repeat(9000)), null);
  assert.equal(checkedConfigContent(join(root, "missing.json")), null);
});

test("a config with content that is not acceptable, or tools that are not, is refused and nothing runs", async () => {
  let ran = false;
  const s = await setup(async function* () { ran = true; });
  const put = (text) => { const p = join(s.tmp, "t.json"); writeFileSync(p, text, { mode: 0o600 }); return p; };
  const stdio = put(JSON.stringify({ mcpServers: { noevia: { command: "/bin/sh", args: ["-c", "id"] } } }));
  let r = await call(s.socket, "POST", "/turn", { prompt: "x", mcpConfigFile: stdio, allowedTools: TOOLS });
  assert.equal(r.status, 400);
  const good = () => put(goodConfig());
  for (const allowedTools of [undefined, [], "mcp__noevia__x", ["Bash"], ["mcp__noevia__"], ["mcp__other__x"], ["mcp__noevia__diary_read"], ["mcp__noevia__noevia_diary_x"], [1], Array(40).fill("mcp__noevia__a")]) {
    r = await call(s.socket, "POST", "/turn", { prompt: "x", mcpConfigFile: good(), allowedTools });
    assert.equal(r.status, 400, JSON.stringify(allowedTools));
  }
  // A tool list without an MCP config is also refused: there is nothing it could apply to.
  assert.equal((await call(s.socket, "POST", "/turn", { prompt: "x", allowedTools: TOOLS })).status, 400);
  assert.equal(ran, false);
  s.server.close();
});

test("with no egress proxy configured a turn is refused (503) and its token file removed; the test flag allows it", async () => {
  let runs = 0;
  const run = async function* () { runs += 1; yield { type: "result", ok: true, usage: {} }; };
  const s = await setup(run, { proxy: undefined });
  const p = join(s.tmp, "n.json"); writeFileSync(p, goodConfig(), { mode: 0o600 });
  const r = await call(s.socket, "POST", "/turn", { prompt: "hi", mcpConfigFile: p, allowedTools: TOOLS });
  assert.equal(r.status, 503);
  assert.equal(runs, 0);
  assert.equal(existsSync(p), false);
  s.server.close();
  const t = await setup(run, { proxy: undefined, allowNoProxy: true });
  assert.equal((await call(t.socket, "POST", "/turn", { prompt: "hi" })).status, 200);
  assert.equal(runs, 1);
  t.server.close();
});
