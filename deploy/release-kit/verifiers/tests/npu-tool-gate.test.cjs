"use strict";
// verify-npu-tool-gate.cjs against a made-up app and a made-up filter on loopback. The app may ask the filter's model for a
// turn that offers only the card (as until now) or not: both are right. A filter that is never asked is not.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");

/**
 * `builtin`: the app offers a built-in tool on every turn. `card`: a turn with nothing but the card asks too.
 * `never`: no turn asks. `onlyWeb`: only the web question asks. `privateCard`, `privateAsks`: a chat that its id makes private is
 * drawn a card, or asks the filter. `noWeb`: the web tools are gone from the web question. `casualTool`: the filter leaves the web
 * tools on a casual turn, and one is used. `others(n)`: how often somebody else asks during the nth turn. `restart(n)`: the filter
 * starts anew during it. `answers`: whether the filter answers the nth request.
 */
async function stand({ builtin = false, card = false, never = false, onlyWeb = false, diary = false, privateCard = false, privateAsks = false, noWeb = false, casualTool = false, others = () => 0, restart = () => false, answers = () => true, ms = 9, firstOnly = false }) {
  const st = { started_at: 1, classify_reqs: 40, classify_ok: 40, classify_err: 0, latencies_ms: [], s1_ms: [] };
  const turns = [];
  const server = http.createServer(async (req, res) => {
    let text = "";
    for await (const c of req) text += c;
    if (req.url === "/stats") return res.end(JSON.stringify(st));
    if (req.url !== "/api/chat") return res.end("{}");
    const body = JSON.parse(text);
    const web = /search the web/i.test(body.message);
    const tools = [...(builtin ? ["clock"] : []), ...(web || body.webMode === "on" ? ["tavily_search"] : [])];
    const offline = /offline-only/.test(body.message);
    const priv = body.chatId.startsWith("diary-");
    const first = !turns.some((t) => t.chatId === body.chatId);
    const asks = (firstOnly && first && (priv || offline)) || (priv ? privateAsks : !never && (!offline || diary) && (!onlyWeb || web) && (tools.length > 0 || card));
    turns.push({ chatId: body.chatId, message: body.message, webMode: body.webMode, asks, priv });
    if (restart(turns.length)) Object.assign(st, { started_at: st.started_at + 1, classify_reqs: 0, classify_ok: 0, classify_err: 0, latencies_ms: [], s1_ms: [] });
    for (let n = others(turns.length); n > 0; n--) { st.classify_reqs += 1; st.classify_ok += 1; st.latencies_ms.push(ms); st.s1_ms.push(8); }
    if (asks) {
      st.classify_reqs += 1;
      const ok = answers(turns.filter((t) => t.asks).length);
      st[ok ? "classify_ok" : "classify_err"] += 1;
      if (ok) { st.latencies_ms.push(ms); st.s1_ms.push(8); }
    }
    res.writeHead(200, { "content-type": "text/event-stream" });
    const send = (v) => res.write(`data: ${JSON.stringify(v)}\n\n`);
    send({ type: "tools_scope", text: tools.includes("tavily_search") ? "Web search" : "" });
    if ((web && !noWeb) || (casualTool && !web && !offline && !priv && tools.includes("tavily_search"))) send({ type: "tool_result", name: "tavily_search", text: "synthetic" });
    if (/checklist card/.test(body.message) && (!priv || privateCard)) send({ type: "ui", uiId: "ui_x", v: 1 });
    send({ type: "delta", text: "Synthetic answer." });
    send({ type: "done" });
    res.end();
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { turns, url: `http://127.0.0.1:${server.address().port}`, close: () => { server.closeAllConnections(); server.close(); } };
}

async function verify(app, mode = "live", more = []) {
  const a = await stand(app);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "qa-npu-"));
  const env = path.join(dir, "a.env");
  fs.writeFileSync(env, "QA_MEMBER_USER=qa\nQA_MEMBER_PASSWORD=synthetic\n");
  const child = spawn(process.execPath, [path.join(__dirname, "../verify-npu-tool-gate.cjs"), mode, "--base-url", a.url, "--accounts-env", env, "--stats-url", `${a.url}/stats`, ...more]);
  let log = "";
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => { log += d; });
  const code = await new Promise((r) => child.once("close", r));
  fs.rmSync(dir, { recursive: true, force: true });
  a.close();
  return { code, log, turns: a.turns };
}

/** What the release script looks for before it prints NPU_GATE_FUNCTIONAL_VERIFIED=ok. */
const FUNCTIONAL = ["PASS: live-web turn called NPU s1-router", "PASS: live-web turn kept/used web tools", "PASS: casual turn called NPU s1-router",
  "PASS: casual turn narrowed cleanly", "PASS: Diary/private turn made ZERO NPU calls", "PASS: Diary/private turn used ZERO web/external tools", "LATENCY_SUMMARY:"];
const functional = (log) => FUNCTIONAL.every((line) => log.includes(line));
/** The words on which it runs the check a second time. */
const RETRY = "classify_ok delta=0";

test("an app that asks for the card alone is green, by the same turns as before", async () => {
  const { code, log, turns } = await verify({ card: true });
  assert.equal(code, 0, log);
  assert.ok(functional(log) && log.includes("NPU_GATE_LIVE_VERIFY_PASS") && !log.includes("INFO:"), log);
  assert.equal(turns.length, 11);
  assert.ok(turns.every((t) => t.webMode === "auto"));
});

test("an app that does not ask for the card alone is green, built-in tools on offer or not", async () => {
  const withTool = await verify({ builtin: true });
  assert.equal(withTool.code, 0, withTool.log);
  assert.ok(functional(withTool.log) && !withTool.log.includes("INFO:"), withTool.log);
  assert.equal(withTool.turns.length, 11);

  const cardOnly = await verify({});
  assert.equal(cardOnly.code, 0, cardOnly.log);
  assert.ok(functional(cardOnly.log) && !cardOnly.log.includes(RETRY), cardOnly.log);
  const jokes = cardOnly.turns.filter((t) => /penguins/.test(t.message));
  assert.deepEqual(jokes.map((t) => [t.webMode, t.asks]), [["auto", false], ["on", true]]);
  assert.match(cardOnly.log, /"samples":9/);
});

test("a filter that is never asked is red, also when only the web question asks it", async () => {
  for (const app of [{ never: true }, { onlyWeb: true }, { onlyWeb: true, builtin: true }]) {
    const { code, log } = await verify(app);
    assert.equal(code, 1, log);
    assert.ok(!functional(log) && log.includes(RETRY), log);
  }
});

test("a casual question that got no answer is still red, and still tried again by the caller", async () => {
  for (const app of [{ card: true }, { builtin: true }]) {
    const { code, log, turns } = await verify({ ...app, answers: (n) => n !== 2 });
    assert.equal(code, 1, log);
    assert.ok(log.includes(`FAIL: casual turn called NPU s1-router (${RETRY})`), log);
    assert.equal(turns.length, 2, "no second turn talks it away");
  }
});

test("web tools gone from a turn that needs them are red", async () => {
  for (const app of [{ card: true }, { builtin: true }, {}]) {
    const { code, log } = await verify({ ...app, noWeb: true });
    assert.equal(code, 1, log);
    assert.ok(log.includes("FAIL: live-web turn kept/used web tools") && !functional(log), log);
  }
});

test("narrowed cleanly is read from the turn that had tools on offer", async () => {
  const { code, log, turns } = await verify({ casualTool: true });
  assert.equal(code, 1, log);
  assert.ok(log.includes("FAIL: casual turn narrowed cleanly with zero tool/web calls (toolCount=1)") && !functional(log), log);
  assert.deepEqual(turns.map((t) => t.webMode), ["auto", "auto", "on"]);
});

test("somebody else's question during a private turn is measured once more; twice in a row is red", async () => {
  // The turns: 1 web, 2 casual, 3 private by its words, 4 private by its chat id (one later after a repeat).
  for (const n of [3, 4]) {
    const once = await verify({ card: true, others: (t) => (t === n ? 1 : 0) });
    assert.equal(once.code, 0, once.log);
    assert.ok(functional(once.log) && once.log.includes("measured once more"), once.log);
    assert.equal(once.turns.length, 12);
    const twice = await verify({ card: true, others: (t) => (t === n || t === n + 1 ? 1 : 0) });
    assert.equal(twice.code, 1, twice.log);
    assert.ok(/FAIL: (Diary\/private|private chat) turn made ZERO NPU calls \(classify_reqs delta=1\)/.test(twice.log) && !functional(twice.log), twice.log);
  }
});

test("a private chat that asks only on its first turn is red: each measurement takes a new chat", async () => {
  const r = await verify({ firstOnly: true });
  assert.equal(r.code, 1, r.log);
  assert.ok(/FAIL: (Diary\/private|private chat) turn made ZERO NPU calls/.test(r.log) && !functional(r.log), r.log);
});

test("a card in a private chat is red at once, whatever else happened", async () => {
  const { code, log, turns } = await verify({ card: true, privateCard: true, others: (t) => (t === 4 ? 1 : 0) });
  assert.equal(code, 1);
  assert.ok(log.includes("FAIL: private chat turn got no card"), log);
  assert.equal(turns.filter((t) => t.priv).length, 1);
});

test("a filter that starts anew during a turn is measured once more; twice in a row is red", async () => {
  for (const n of [1, 2, 3, 4]) {
    const once = await verify({ card: true, restart: (t) => t === n });
    assert.equal(once.code, 0, once.log);
    assert.ok(functional(once.log) && once.log.includes("restarted meanwhile"), once.log);
    const twice = await verify({ card: true, restart: (t) => t === n || t === n + 1 });
    assert.equal(twice.code, 1, twice.log);
    assert.ok(!functional(twice.log), twice.log);
  }
});

test("a private turn that asks is red", async () => {
  const { code, log } = await verify({ card: true, diary: true });
  assert.equal(code, 1);
  assert.ok(log.includes("FAIL: Diary/private turn made ZERO NPU calls"), log);
});

test("a private chat that is drawn a card, or that asks the filter, is red, and the release script sees it", async () => {
  for (const app of [{ card: true }, { builtin: true }, {}]) {
    for (const [fault, line] of [
      [{ privateCard: true }, "FAIL: private chat turn got no card (cards=1, refused)"],
      [{ privateAsks: true }, "FAIL: private chat turn made ZERO NPU calls (classify_reqs delta=1)"],
    ]) {
      const { code, log, turns } = await verify({ ...app, ...fault });
      assert.equal(code, 1, log);
      assert.ok(log.includes(line) && !functional(log), log);
      assert.equal(turns.filter((t) => t.priv).length, fault.privateAsks ? 2 : 1, "asking is measured once more, a card is not");
    }
  }
});

test("an older app that draws it is judged by its own rule only when told so", async () => {
  const old = await verify({ card: true, privateCard: true }, "live", ["--card-in-private", "allowed"]);
  assert.equal(old.code, 0, old.log);
  assert.ok(functional(old.log), old.log);
  const asks = await verify({ card: true, privateAsks: true }, "live", ["--card-in-private", "allowed"]);
  assert.equal(asks.code, 1, "asking the filter is never allowed");
});

test("too slow is red for the latency only: every functional line is there", async () => {
  for (const app of [{ card: true }, {}]) {
    const { code, log } = await verify({ ...app, ms: 60 });
    assert.equal(code, 1);
    assert.ok(functional(log) && log.includes("FAIL: NPU gate added latency"), log);
  }
});

test("with the filter's model stopped the chat goes on, and the failed question is seen in every app", async () => {
  const down = { answers: () => false };
  for (const [app, turns] of [[{ card: true }, 1], [{ builtin: true }, 1], [{}, 2]]) {
    const r = await verify({ ...app, ...down }, "fallback");
    assert.equal(r.code, 0, r.log);
    assert.ok(r.log.includes("NPU_GATE_FALLBACK_PASS"), r.log);
    assert.equal(r.turns.length, turns);
  }
  const never = await verify({ never: true, ...down }, "fallback");
  assert.equal(never.code, 1);
});
