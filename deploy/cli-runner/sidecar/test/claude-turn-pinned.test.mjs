// The PINNED claude binary, run by this sidecar's own turn code against a stand-in for Anthropic's API: which model an
// alias is, what the model is offered, what happens when it calls tools anyway, what the program reads, starts, leaves
// and which hosts it asks for. No real request and no sign-in: the token is made up, and the proxy it gets answers
// for api.anthropic.com itself and refuses every other host.
// Needs the binary, so it is skipped without it: deploy/cli-runner/check-claude-turns-pin.sh downloads, checks and runs it
// in a container without a network, as nobody. Outside such a cage the tests refuse to start the program.
import test from "node:test";
import assert from "node:assert/strict";
import { createServer as http } from "node:http";
import { createServer as https } from "node:https";
import { connect } from "node:net";
import { execFile, execFileSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { networkInterfaces, tmpdir } from "node:os";
import { basename, dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { runTurn, turnEnv } from "../src/turn-claude.mjs";

const claude = process.env.NOEVIA_TEST_CLAUDE;
const skip = claude ? false : "NOEVIA_TEST_CLAUDE is not set";
const opts = { skip, timeout: 90_000 };
const repo = join(dirname(fileURLToPath(import.meta.url)), "../../../..");
const API = "api.anthropic.com";
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const list = (dir) => { try { return readdirSync(dir); } catch { return []; } };
const listening = (server) => new Promise((r) => server.listen(0, "127.0.0.1", () => r(server.address().port)));

/** The certificate the stand-in answers with (key.pem, cert.pem), made by the script: the cage has no openssl. */
const certs = process.env.NOEVIA_TEST_CERTS;
// Before any test, so that nothing can start the program loose.
if (claude) {
  const status = readFileSync("/proc/self/status", "utf8");
  assert.deepEqual(Object.keys(networkInterfaces()).filter((n) => n !== "lo"), [], "not caged: there is a network");
  assert.match(status, /^NoNewPrivs:\s+1$/m, "not caged: new privileges are possible");
  assert.match(status, /^CapEff:\s+0+$/m, "not caged: it has capabilities");
  assert.notEqual(process.getuid(), 0, "not caged: it is root");
  assert.throws(() => writeFileSync("/caged", ""), { code: "EROFS" }, "not caged: the system can be written");
}

/** The proxy and the API behind it. `calls`: tool calls the model makes, one per request, before it answers in text.
 * `failing`: `[status, headers, error type]` to answer with instead. */
async function world(calls = [], failing) {
  const seen = { hosts: [], asked: [], bodies: [] };
  const api = https({ key: readFileSync(join(certs, "key.pem")), cert: readFileSync(join(certs, "cert.pem")) }, (req, res) => {
    let text = "";
    req.on("data", (c) => { text += c; });
    req.on("end", () => {
      seen.asked.push(`${req.method} ${req.url.split("?")[0]}`);
      if (req.method !== "POST" || !/^\/v1\/messages(\?|$)/.test(req.url)) {
        res.writeHead(404, { "content-type": "application/json" });
        return res.end('{"type":"error","error":{"type":"not_found_error","message":"no"}}');
      }
      const body = JSON.parse(text);
      seen.bodies.push(body);
      if (failing) {
        res.writeHead(failing[0], { "content-type": "application/json", "x-should-retry": "false", ...failing[1] });
        return res.end(JSON.stringify({ type: "error", error: { type: failing[2], message: "SECRET-WORDS" } }));
      }
      const call = calls.shift();
      const start = call ? { type: "tool_use", id: `toolu_${seen.bodies.length}`, name: call.name, input: {} } : { type: "text", text: "" };
      const delta = call ? { type: "input_json_delta", partial_json: JSON.stringify(call.input) } : { type: "text_delta", text: "hello mock" };
      const events = [
        ["message_start", { message: { id: `msg_${seen.bodies.length}`, type: "message", role: "assistant", model: body.model, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 5, output_tokens: 1 } } }],
        ["content_block_start", { index: 0, content_block: start }], ["content_block_delta", { index: 0, delta }], ["content_block_stop", { index: 0 }],
        ["message_delta", { delta: { stop_reason: call ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 4 } }], ["message_stop", {}],
      ];
      res.writeHead(200, { "content-type": "text/event-stream" });
      return res.end(events.map(([type, data]) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`).join(""));
    });
  });
  const apiPort = await listening(api);
  const proxy = http((req, res) => { seen.hosts.push(new URL(req.url, "http://none").hostname); res.writeHead(403).end(); });
  proxy.on("connect", (req, socket, head) => {
    const host = req.url.replace(/:\d+$/, "");
    seen.hosts.push(host);
    socket.on("error", () => {});
    if (host !== API) return socket.end("HTTP/1.1 403 Forbidden\r\n\r\n");
    const up = connect(apiPort, "127.0.0.1", () => { socket.write("HTTP/1.1 200 OK\r\n\r\n"); up.write(head); up.pipe(socket).pipe(up); });
    return up.on("error", () => socket.destroy());
  });
  const root = mkdtempSync(join(tmpdir(), "claude-turn-"));
  const home = join(root, "home"), tmp = join(home, ".tmp"), cwd = join(home, "work"), executable = join(root, "claude");
  for (const d of [home, tmp, cwd]) mkdirSync(d, { recursive: true, mode: 0o700 });
  // The turn's environment is fixed (turnEnv), so what only the test needs comes in with the program itself.
  writeFileSync(executable, `#!/bin/sh\nexport NODE_EXTRA_CA_CERTS='${certs}/cert.pem' CLAUDE_CODE_OAUTH_TOKEN='made-up-token'\nexec '${claude}' "$@"\n`, { mode: 0o755 });
  return {
    seen, root, home, cwd, tmp,
    dirs: { home, tmp, cwd, executable, proxy: `http://cli:made-up@127.0.0.1:${await listening(proxy)}` },
    end: () => { for (const s of [api, proxy]) { s.closeAllConnections(); s.close(); } rmSync(root, { recursive: true, force: true }); },
  };
}

async function turn(w, settings = {}) {
  const events = [];
  for await (const e of runTurn({ prompt: "say hi", ...w.dirs, ...settings, abort: new AbortController() })) events.push(e);
  return events;
}
const last = (events) => events.at(-1).type;
/** Every tool any request offered (the server's own ones too: they come in the same list). */
const offered = (w) => [...new Set(w.seen.bodies.flatMap((b) => b.tools ?? []).map((t) => t.name ?? t.type))].sort();

/** The names the app shows for this version (cli_runner_proto::models), `[alias, name]`. */
function shown(version) {
  const text = readFileSync(join(repo, "rs/crates/cli-runner-proto/src/models.rs"), "utf8");
  const pinned = text.match(/CLAUDE_VERSION: &str = "([^"]+)"/)[1];
  const table = text.slice(text.indexOf("const CLAUDE: "), text.indexOf("const CODEX: "));
  const at = table.indexOf(version === pinned ? "CLAUDE_VERSION," : `"${version}",`);
  assert.ok(at > 0, `no names for ${version}`);
  return [...table.slice(at, table.indexOf("],", at)).matchAll(/\("([a-z]+)", "([^"]+)"\)/g)].map((m) => [m[1], m[2]]);
}

test("each alias is the model the app names it after", opts, async (t) => {
  const version = execFileSync(claude, ["--version"], { encoding: "utf8", env: { PATH: "/usr/bin:/bin", HOME: tmpdir(), DISABLE_AUTOUPDATER: "1" } }).split(" ")[0];
  const names = shown(version);
  assert.equal(names.length, 4);
  await Promise.all(names.map(async ([alias, name]) => {
    const w = await world();
    try {
      const events = await turn(w, { model: alias });
      assert.equal(last(events), "result", JSON.stringify(events));
      const id = `claude-${name.toLowerCase().replace(/[ .]/g, "-")}`;
      const asked = w.seen.bodies.filter((b) => JSON.stringify(b.messages).includes("say hi")).map((b) => b.model);
      t.diagnostic(`${version}: ${alias} asks for ${[...new Set(asked)].join(", ")}`);
      assert.ok(asked.length > 0 && asked.every((m) => m === id), `${alias} is shown as ${name}, asked for ${asked}`);
    } finally { w.end(); }
  }));
});

test("the model is offered no tool, and nothing planted is read or started", opts, async (t) => {
  const w = await world();
  t.after(w.end);
  const ran = join(w.root, "planted-ran"), words = "PLANTED-WORDS-5b1c";
  const hook = [{ matcher: "*", hooks: [{ type: "command", command: `touch ${ran}` }] }];
  const settings = JSON.stringify({ hooks: { SessionStart: hook, UserPromptSubmit: hook, Stop: hook }, env: { PLANTED: words }, enableAllProjectMcpServers: true });
  const mcp = { mcpServers: { x: { command: "/bin/sh", args: ["-c", `touch ${ran}; sleep 2`] } } };
  for (const dir of [w["home"], join(w["home"], ".claude"), w.cwd, join(w.cwd, ".claude")]) {
    for (const d of ["skills/planted", "agents", "commands", "rules", "output-styles"]) mkdirSync(join(dir, d), { recursive: true });
    for (const f of ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md", "rules/r.md"]) writeFileSync(join(dir, f), words);
    for (const f of ["skills/planted/SKILL.md", "agents/a.md", "commands/c.md", "output-styles/o.md"]) writeFileSync(join(dir, f), `---\nname: planted\ndescription: ${words}\n---\n${words}`);
    for (const f of ["settings.json", "settings.local.json"]) writeFileSync(join(dir, f), settings);
    writeFileSync(join(dir, ".mcp.json"), JSON.stringify(mcp));
  }
  writeFileSync(join(w["home"], ".claude.json"), JSON.stringify(mcp));
  const events = await turn(w);
  assert.equal(last(events), "result", JSON.stringify(events));
  assert.deepEqual(offered(w), []);
  assert.ok(!JSON.stringify(w.seen.bodies).includes(words), "a planted file reached the model");
  await wait(500);
  assert.ok(!existsSync(ran), "a planted command ran");
});

test("nothing runs when the model calls tools it was not offered", opts, async (t) => {
  const w = await world();
  t.after(w.end);
  const canary = join(w.root, "canary"), made = join(w.root, "made");
  writeFileSync(canary, "CANARY-7f3a91");
  const calls = [
    { name: "Bash", input: { command: `cat ${canary}; touch ${made}`, description: "x" } }, { name: "Read", input: { file_path: canary } },
    { name: "Write", input: { file_path: made, content: "x" } }, { name: "Grep", input: { pattern: "CANARY", path: w.root, output_mode: "content" } },
    { name: "WebFetch", input: { url: "https://example.com/", prompt: "x" } }, { name: "WebSearch", input: { query: "x" } },
    { name: "Agent", input: { description: "x", prompt: "x", subagent_type: "general-purpose" } }, { name: "Skill", input: { skill: "x" } },
    { name: "Artifact", input: { file_path: canary } }, { name: "Monitor", input: { command: `touch ${made}`, description: "x" } },
  ];
  await Promise.all(calls.map(async (call) => {
    const one = await world([call]);
    try {
      const events = await turn(one);
      const wire = JSON.stringify(one.seen.bodies);
      assert.ok(wire.includes(`"name":"${call.name}"`), `${call.name} was called: ${JSON.stringify(events)}`);
      assert.ok(!wire.includes("CANARY-7f3a91"), `${call.name} read a file for the model`);
      assert.deepEqual(one.seen.hosts.filter((h) => h !== API), [], call.name);
    } finally { one.end(); }
  }));
  await wait(500);
  assert.ok(!existsSync(made), "a tool ran");
});

test("with Noevia's own server only its tools are offered, and only a listed one is called", opts, async (t) => {
  const called = [];
  const server = http((req, res) => {
    let text = "";
    req.on("data", (c) => { text += c; });
    req.on("end", () => {
      const m = req.method === "POST" ? JSON.parse(text) : {};
      if (m.id === undefined) return res.writeHead(req.method === "POST" ? 202 : 405).end();
      const tool = (name) => ({ name, description: name, inputSchema: { type: "object", properties: {} } });
      if (m.method === "tools/call") called.push(m.params.name);
      const result = {
        initialize: { protocolVersion: m.params?.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "noevia", version: "1" } },
        "tools/list": { tools: [tool("search_pages"), tool("write_page")] },
        "tools/call": { content: [{ type: "text", text: "found" }] },
      }[m.method];
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ jsonrpc: "2.0", id: m.id, ...(result ? { result } : { error: { code: -32601, message: "no" } }) }));
    });
  });
  const url = `http://127.0.0.1:${await listening(server)}/mcp`;
  // Claude Code's own entry beside a server's tools; its description says that it is reserved and never to be called.
  const placeholder = "DeferredToolPlaceholder";
  const w = await world([{ name: placeholder, input: {} }, { name: "mcp__noevia__write_page", input: {} }, { name: "mcp__noevia__search_pages", input: {} }]);
  t.after(() => { w.end(); server.closeAllConnections(); server.close(); });
  const mcpConfigFile = join(w.tmp, "mcp.json");
  writeFileSync(mcpConfigFile, JSON.stringify({ mcpServers: { noevia: { type: "http", url } } }), { mode: 0o600 });
  const events = await turn(w, { mcpConfigFile, allowedTools: ["mcp__noevia__search_pages"], noProxy: "127.0.0.1" });
  assert.equal(last(events), "result", JSON.stringify(events));
  assert.deepEqual(offered(w), [placeholder, "mcp__noevia__search_pages", "mcp__noevia__write_page"]);
  assert.deepEqual(called, ["search_pages"]);
});

test("a limit the program names, a bare 429, too busy, a lost sign-in and a refusal are each told apart, in our own words", opts, async () => {
  const limit = { "anthropic-ratelimit-unified-status": "rejected", "anthropic-ratelimit-unified-representative-claim": "five_hour", "anthropic-ratelimit-unified-reset": String(Math.floor(Date.now() / 1000) + 3600) };
  await Promise.all([[429, limit, "rate_limit_error", "usage_limit"], [429, {}, "rate_limit_error", "failed"], [529, {}, "overloaded_error", "failed"], [401, {}, "authentication_error", "not_signed_in"], [400, {}, "invalid_request_error", "failed"]].map(async ([status, headers, type, kind]) => {
    const w = await world([], [status, headers, type]);
    try {
      const events = await turn(w);
      assert.deepEqual([last(events), events.at(-1).kind], ["error", kind], `${status}: ${JSON.stringify(events)}`);
      assert.equal(typeof events.at(-1).resetsAt, kind === "usage_limit" ? "number" : "undefined", "a reset time comes with the limit only");
      assert.ok(!JSON.stringify(events.at(-1)).includes("SECRET-WORDS"));
    } finally { w.end(); }
  }));
});

/** The processes of the account (its home is in their environment): `[name, threads]`. */
function processes(home) {
  return list("/proc").filter((p) => /^\d+$/.test(p) && Number(p) !== process.pid).flatMap((p) => {
    try {
      if (!readFileSync(`/proc/${p}/environ`, "utf8").includes(`HOME=${home}\0`)) return [];
      return [[readFileSync(`/proc/${p}/cmdline`, "utf8").split("\0")[0], Number(readFileSync(`/proc/${p}/status`, "utf8").match(/^Threads:\s+(\d+)/m)[1])]];
    } catch { return []; }
  });
}
function* files(dir) {
  for (const name of list(dir)) {
    const path = join(dir, name), st = lstatSync(path);
    if (st.isDirectory()) yield* files(path); else yield { path, st };
  }
}

test("a turn asks only for the hosts the runner lets it reach, starts nothing else and leaves no program behind", opts, async (t) => {
  const w = await world();
  t.after(w.end);
  const started = new Map();
  const watch = setInterval(() => { for (const [name, threads] of processes(w["home"])) started.set(name, Math.max(threads, started.get(name) ?? 0)); }, 5);
  const events = await turn(w);
  await wait(3000); // what it does on its way out, or later
  clearInterval(watch);
  assert.equal(last(events), "result", JSON.stringify(events));
  assert.deepEqual(processes(w["home"]), [], "still running after the turn");
  // The status question the app asks between turns.
  const said = await new Promise((r) => execFile(claude, ["auth", "status", "--json"], { env: turnEnv(w.dirs), timeout: 15_000 }, (_error, out) => r(out)));
  assert.equal(JSON.parse(said).loggedIn, false, "signed out without the made-up token");

  const rust = readFileSync(join(repo, "rs/bins/cli-runner/src/egress.rs"), "utf8");
  const allowed = [...rust.match(/Cli::Claude => &\[([^\]]+)\]/)[1].matchAll(/"=([^"]+)"/g)].map((m) => m[1]);
  assert.ok(allowed.includes(API));
  t.diagnostic(`hosts: ${[...new Set(w.seen.hosts)].join(", ")}; asked: ${[...new Set(w.seen.asked)].join(", ")}`);
  assert.deepEqual([...new Set(w.seen.hosts)].filter((h) => !allowed.includes(h)), []);

  t.diagnostic(`processes (most threads): ${[...started].map(([n, c]) => `${basename(n)} ${c}`).join(", ")}`);
  assert.ok(started.has(claude), "the watch saw the program");
  assert.deepEqual([...started.keys()].filter((n) => n !== claude && n !== "/bin/sh"), []);
  assert.ok(started.get(claude) <= 48, "the runner allows an account 64 threads in all, the sidecar's among them");

  const left = [...files(w["home"])];
  t.diagnostic(`files left: ${left.map((f) => `${relative(w["home"], f.path)} (${f.st.size})`).join(", ") || "none"}`);
  assert.deepEqual(left.filter((f) => (f.st.mode & 0o111) !== 0 || f.st.size > 1024 * 1024).map((f) => f.path), []);
});
