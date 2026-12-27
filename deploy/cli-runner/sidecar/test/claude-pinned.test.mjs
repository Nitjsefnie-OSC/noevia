// The PINNED claude binary, run by this sidecar's own turn code against a mock model API: nothing of a chat may stay in
// the account's home (or anywhere else it can write) once a turn is over. Made-up sign-in, made-up text.
// Needs the binary, so it is skipped without it: deploy/cli-runner/check-claude-pin.sh downloads, checks and runs it.
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { randomBytes } from "node:crypto";
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, lstatSync, writeFileSync, rmSync } from "node:fs";
import { gunzipSync, inflateSync, zstdDecompressSync } from "node:zlib";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";
import { query } from "@anthropic-ai/claude-agent-sdk";
import { runTurn, buildOptions } from "../src/turn-claude.mjs";

const claude = process.env.NOEVIA_TEST_CLAUDE;
const skip = claude ? false : "NOEVIA_TEST_CLAUDE is not set";
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

/** A stand-in for the model API: streams `answer` in pieces; `mode` "hang" stops in the middle, "fail" answers 400. */
async function api(answer, mode) {
  const seen = [];
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (c) => { body += c; });
    req.on("end", async () => {
      seen.push({ path: req.url, body });
      if (req.method !== "POST" || !req.url.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(404, { "content-type": "application/json" });
        return res.end('{"type":"error","error":{"type":"not_found_error","message":"no"}}');
      }
      if (mode === "fail") {
        res.writeHead(400, { "content-type": "application/json" });
        return res.end(JSON.stringify({ type: "error", error: { type: "invalid_request_error", message: `bad ${answer}` } }));
      }
      const send = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);
      res.writeHead(200, { "content-type": "text/event-stream" });
      const model = JSON.parse(body).model;
      send("message_start", { message: { id: "msg_1", type: "message", role: "assistant", model, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 5, output_tokens: 1 } } });
      send("content_block_start", { index: 0, content_block: { type: "text", text: "" } });
      send("content_block_delta", { index: 0, delta: { type: "text_delta", text: answer } });
      if (mode === "hang") return undefined;
      await wait(50);
      send("content_block_delta", { index: 0, delta: { type: "text_delta", text: " done" } });
      send("content_block_stop", { index: 0 });
      send("message_delta", { delta: { stop_reason: "end_turn", stop_sequence: null }, usage: { output_tokens: 4 } });
      send("message_stop", {});
      return res.end();
    });
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { seen, url: `http://127.0.0.1:${server.address().port}`, close: () => { server.closeAllConnections(); server.close(); } };
}

/** An account's directories as server.mjs lays them out, and a claude that finds the mock and a made-up sign-in. */
function account(url) {
  const root = mkdtempSync(join(tmpdir(), "claude-pinned-"));
  const home = join(root, "home"), tmp = join(home, ".tmp"), cwd = join(home, "work"), bin = join(root, "claude");
  for (const d of [home, tmp, cwd]) mkdirSync(d, { recursive: true, mode: 0o700 });
  // The turn's environment is fixed (turnEnv), so what only the test needs comes in with the program itself.
  writeFileSync(bin, `#!/bin/sh\nexport ANTHROPIC_BASE_URL='${url}' CLAUDE_CODE_OAUTH_TOKEN='made-up-token'\nexec '${claude}' "$@"\n`, { mode: 0o755 });
  return { root, dirs: { home, tmp, cwd, executable: bin } };
}

function* files(dir) {
  let names;
  try { names = readdirSync(dir); } catch { return; }
  for (const name of names) {
    const path = join(dir, name);
    let st;
    try { st = lstatSync(path); } catch { continue; }
    yield { path, st };
    if (st.isDirectory()) yield* files(path);
  }
}

/** Every way `text` may stand in a file: as it is, base64 at each offset, hex. */
function forms(text) {
  const b64 = [0, 1, 2].map((n) => Buffer.from("x".repeat(n) + text).toString("base64").slice(n ? 4 : 0).replace(/=+$/, "").slice(0, -2));
  return [text, Buffer.from(text).toString("hex"), ...b64];
}

/** The files written since `since` that hold one of `marks`, under the account's root and the machine's shared places. */
function holding(root, marks, since) {
  const wanted = marks.flatMap(forms);
  const places = [root, ...["/tmp", "/var/tmp", "/dev/shm", tmpdir()].filter((d) => !root.startsWith(`${d}/`) || d !== tmpdir())];
  const found = new Set();
  for (const place of new Set(places)) {
    for (const { path, st } of files(place)) {
      if (st.mtimeMs < since || (typeof process.getuid === "function" && st.uid !== process.getuid())) continue;
      if (wanted.some((w) => path.includes(w))) found.add(path);
      if (!st.isFile() || st.size > 64 * 1024 * 1024) continue;
      let raw;
      try { raw = readFileSync(path); } catch { continue; }
      const views = [raw];
      for (const open of [gunzipSync, inflateSync, zstdDecompressSync]) { try { views.push(open(raw)); } catch { /* not packed that way */ } }
      if (views.some((v) => wanted.some((w) => v.includes(w)))) found.add(path);
    }
  }
  return [...found];
}

const mark = (kind) => `${kind}-${randomBytes(12).toString("hex")}`;

async function turn({ mode, prompt, answer }) {
  const mock = await api(answer, mode);
  const { root, dirs } = account(mock.url);
  const since = Date.now() - 1000;
  const abort = new AbortController();
  const events = [];
  for await (const e of runTurn({ prompt, ...dirs, abort })) {
    events.push(e);
    if (mode === "hang" && e.type === "text") abort.abort();
  }
  await wait(1500); // a program that writes on its way out
  mock.close();
  return { root, dirs, since, events, seen: mock.seen };
}

for (const [label, mode, size] of [["ended well", "ok", 0], ["with a very long question", "ok", 100 * 1024], ["stopped half way", "hang", 0], ["failed", "fail", 0]]) {
  test(`nothing of a turn that ${label} stays in the home of the pinned claude`, { skip, timeout: 120_000 }, async (t) => {
    const question = mark("QUESTION"), answer = mark("ANSWER");
    const r = await turn({ mode, prompt: `${question} ${"long ".repeat(size / 5)}${question}`, answer });
    t.after(() => rmSync(r.root, { recursive: true, force: true }));
    assert.ok(r.seen.some((s) => s.body.includes(question)), `the question reached the program: ${JSON.stringify(r.events)}`);
    if (mode !== "fail") assert.ok(r.events.some((e) => e.type === "text" && e.text.includes(answer)), JSON.stringify(r.events));
    if (mode === "ok") assert.equal(r.events.at(-1).type, "result", JSON.stringify(r.events));
    const left = [...files(r.dirs["home"])].filter((f) => f.st.isFile()).map((f) => `${relative(r.root, f.path)} (${f.st.size})`);
    t.diagnostic(`files left: ${left.join(", ") || "none"}`);
    assert.deepEqual(holding(r.root, [question, answer], r.since).map((p) => relative(r.root, p)), []);
  });
}

test("the search finds a chat the pinned claude does keep", { skip, timeout: 120_000 }, async (t) => {
  const question = mark("QUESTION"), answer = mark("ANSWER");
  const mock = await api(answer, "ok");
  const { root, dirs } = account(mock.url);
  t.after(() => { mock.close(); rmSync(root, { recursive: true, force: true }); });
  const since = Date.now() - 1000;
  const options = { ...buildOptions({ ...dirs, abort: new AbortController(), stderr: () => {} }), persistSession: true };
  const one = async function* () { yield { type: "user", message: { role: "user", content: question }, parent_tool_use_id: null }; };
  for await (const _ of query({ prompt: one(), options })) { /* to its end */ }
  await wait(1500);
  const kept = holding(root, [question, answer], since);
  t.diagnostic(`kept with sessions on: ${kept.map((p) => relative(root, p)).join(", ")}`);
  assert.ok(kept.length > 0, "with sessions switched on the chat is in the home, and this test sees it");
});
