// The wire-level canary (L8): a stub CLI records its argv, its whole environment, the MCP config it was given and every
// stdin line; the tests assert what may and may not reach a vendor CLI.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, existsSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { runTurn, classify, FIXED_ENV, buildOptions, turnEnv, isDiaryTool, checkedToolList } from "../src/turn-claude.mjs";
import { checkedConfigFile } from "../src/server.mjs";

// The CLI gets a fixed PATH, so the stub is run through the absolute path of this node, not `env node`.
const stubSource = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "stub-claude.mjs"), "utf8").replace(/^#!.*\n/, `#!${process.execPath}\n`);
const stubDir = mkdtempSync(join(tmpdir(), "stub-"));
const stub = join(stubDir, "claude");
writeFileSync(stub, stubSource, { mode: 0o755 });
const SECRET = "tok_CANARY_9f3a7c1e5d2b";   // a stand-in for the per-turn MCP token
const BRAIN = "BRAIN_PAGE_CANARY_71b2";      // a stand-in for brain/Diary text that must never reach the CLI

function account() {
  const root = mkdtempSync(join(tmpdir(), "sidecar-"));
  const home = join(root, "home"), tmp = join(root, "tmp"), cwd = join(home, "work");
  for (const d of [home, tmp, cwd]) mkdirSync(d, { recursive: true, mode: 0o700 });
  return { root, home, tmp, cwd };
}
async function collect(it) { const out = []; for await (const e of it) out.push(e); return out; }
const record = (a) => JSON.parse(readFileSync(join(a["home"], "stub-record.json"), "utf8"));

test("a turn streams text, ends with counts, and the CLI sees a fixed environment only", async () => {
  const a = account();
  process.env.AMBIENT_SECRET_CANARY = "ambient_" + SECRET; // in OUR environment: it must not reach the CLI
  process.env.ANTHROPIC_API_KEY = "sk-ant-canary-never";
  const cfg = join(a.tmp, "mcp.json");
  writeFileSync(cfg, JSON.stringify({ mcpServers: { noevia: { type: "http", url: "http://127.0.0.1:1/mcp", headers: { authorization: `Bearer ${SECRET}` } } } }), { mode: 0o600 });
  const events = await collect(runTurn({ prompt: "hi", ...a, executable: stub, model: "stub-model", effort: "low", mcpConfigFile: cfg }));
  assert.deepEqual(events.filter((e) => e.type === "text").map((e) => e.text), ["hello ", "world"]);
  const last = events.at(-1);
  assert.equal(last.type, "result");
  assert.deepEqual(last.usage, { input: 3, output: 2, cacheRead: 1, cacheCreate: 0 });

  const r = record(a);
  // environment: exactly the fixed list plus the account's own directories; nothing inherited, no key
  const allowed = new Set([...Object.keys(FIXED_ENV), "HOME", "CLAUDE_CONFIG_DIR", "TMPDIR", "PWD", "SHLVL", "_", "OLDPWD",
    // set by the SDK itself, not by us
    "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_AGENT_SDK_VERSION", "CLAUDE_CODE_SDK_READS_SESSION_STATE", "BUN_ENABLE_CRASH_REPORTING"]);
  assert.equal(r.env.BUN_ENABLE_CRASH_REPORTING, "0", "crash reports are off");
  const stray = Object.keys(r.env).filter((k) => !allowed.has(k));
  assert.deepEqual(stray, [], `unexpected environment variables reached the CLI: ${stray}`);
  assert.equal(r.env["HOME"], a["home"]);
  assert.ok(!JSON.stringify(r.env).includes("canary"), "an ambient secret reached the CLI environment");
  // argv: built-ins off, no settings, only our MCP config, no token anywhere in argv/env/stdin
  const argv = r.argv.join(" ");
  assert.match(argv, /--strict-mcp-config/);
  assert.match(argv, /--mcp-config/);
  assert.match(argv, /--setting-sources/);
  assert.match(argv, /--tools/);
  for (const [name, text] of [["argv", argv], ["env", JSON.stringify(r.env)], ["stdin", JSON.stringify(r.stdin)]]) {
    assert.ok(!text.includes(SECRET), `the MCP token is in the CLI's ${name}`);
  }
  // the token is only in the 0600 file we handed over
  assert.ok(r.mcpConfig.includes(SECRET));
});

test("text the sidecar holds but was not given as the prompt does not reach the CLI; the prompt is exactly what was given", async () => {
  const a = account();
  // The canary is really present where the sidecar could pick it up: in its own environment and in files of the account.
  process.env.BRAIN_CANARY_TEXT = BRAIN;
  writeFileSync(join(a.cwd, "brain-page.md"), BRAIN);
  writeFileSync(join(a.tmp, "brain-note.txt"), BRAIN);
  try {
    await collect(runTurn({ prompt: "plain question", ...a, executable: stub }));
  } finally {
    delete process.env.BRAIN_CANARY_TEXT;
  }
  const wire = JSON.stringify(record(a));
  assert.ok(!wire.includes(BRAIN), "text that was not in the prompt reached the CLI (argv, environment or stdin)");
  assert.ok(wire.includes("plain question"));
  // And the same prompt that does carry it shows the check can fail.
  const b = account();
  await collect(runTurn({ prompt: `with ${BRAIN}`, ...b, executable: stub }));
  assert.ok(JSON.stringify(record(b)).includes(BRAIN), "the canary check cannot detect text on the wire");
});

test("a proxied turn sets the proxy variables and NO_PROXY for the MCP host; no proxy sets none", async () => {
  const a = account();
  const env = turnEnv({ home: a["home"], tmp: a.tmp, proxy: "http://127.0.0.1:3128", noProxy: "192.0.2.7" });
  assert.equal(env.HTTPS_PROXY, "http://127.0.0.1:3128");
  assert.equal(env.HTTP_PROXY, "http://127.0.0.1:3128");
  assert.equal(env.NO_PROXY, "192.0.2.7");
  assert.equal(env.no_proxy, "192.0.2.7");
  const bare = turnEnv({ home: a["home"], tmp: a.tmp });
  assert.deepEqual(Object.keys(bare).filter((k) => /proxy/i.test(k)), []);
  const events = await collect(runTurn({ prompt: "hi", ...a, executable: stub, proxy: "http://127.0.0.1:3128", noProxy: "127.0.0.1" }));
  assert.equal(events.at(-1).type, "result");
  assert.equal(record(a).env.NO_PROXY, "127.0.0.1");
});

test("canUseTool allows exactly the listed read-only tools and denies everything else, Diary tools included", async () => {
  const a = account();
  const allowedTools = ["mcp__noevia__search_pages", "mcp__noevia__read_page"];
  const { canUseTool } = buildOptions({ ...a, allowedTools, abort: new AbortController() });
  for (const name of allowedTools) assert.equal((await canUseTool(name)).behavior, "allow", name);
  for (const name of ["mcp__noevia__write_page", "mcp__noevia__", "mcp__noevia__search_pages2", "mcp__other__search_pages", "Bash", "Read", "WebFetch", "",
    "mcp__noevia__diary_read", "mcp__noevia__noevia_diary_x", "diary_search", "mcp__noevia_diary__read"]) {
    assert.equal((await canUseTool(name)).behavior, "deny", name);
  }
  // A listed Diary tool is still denied (the list itself is refused by checkedToolList, and canUseTool does not trust it).
  const sneaky = buildOptions({ ...a, allowedTools: ["mcp__noevia__diary_read"], abort: new AbortController() });
  assert.equal((await sneaky.canUseTool("mcp__noevia__diary_read")).behavior, "deny");
  // No list at all: nothing is allowed, not even Noevia's own prefix.
  const none = buildOptions({ ...a, abort: new AbortController() });
  assert.equal((await none.canUseTool("mcp__noevia__search_pages")).behavior, "deny");
});

test("the Diary tool rule matches the Rust side's, and the tool list is exact", () => {
  for (const n of ["diary_read", "Diary-search", "diary", "mcp__noevia__diary_x", "mcp__noevia_diary__x", "noevia_diary", "a.diary_x", "mcp__s__noevia-diary-x"]) assert.equal(isDiaryTool(n), true, n);
  for (const n of ["search_pages", "mcp__noevia__read_page", "diaryless", "mcp__noevia__daily", "notes"]) assert.equal(isDiaryTool(n), false, n);
  assert.deepEqual(checkedToolList(["mcp__noevia__a", "mcp__noevia__a", "mcp__noevia__b"]), ["mcp__noevia__a", "mcp__noevia__b"]);
  for (const bad of [undefined, null, [], "x", ["Bash"], ["mcp__noevia__diary_x"], ["mcp__noevia__A"], [1], ["mcp__noevia__a b"], Array(33).fill("mcp__noevia__a")]) {
    assert.equal(checkedToolList(bad), null, JSON.stringify(bad));
  }
});

test("a usage limit is a fixed sentence with the reset time; the CLI's own text is not passed on", async () => {
  const a = account();
  writeFileSync(join(a["home"], "stub-mode"), "limit");
  const events = await collect(runTurn({ prompt: "hi", ...a, executable: stub }));
  const err = events.at(-1);
  assert.equal(err.type, "error");
  assert.equal(err.kind, "usage_limit");
  assert.equal(err.resetsAt, 1900000000);
  assert.ok(!JSON.stringify(err).includes("Claude AI usage limit reached"));
});

test("a turn without a sign of the model ends with our own sentence, and the CLI is gone; a stopped one says nothing", async () => {
  const a = account();
  writeFileSync(join(a["home"], "stub-mode"), "silent");
  const begun = Date.now();
  const events = await collect(runTurn({ prompt: "hi", ...a, executable: stub, firstSignMs: 1500 }));
  assert.deepEqual(events.map((e) => e.kind ?? e.type), ["init", "no_answer"]);
  assert.ok(Date.now() - begun >= 1400);
  const gone = () => { try { process.kill(record(a).pid, 0); return false; } catch { return true; } };
  for (let i = 0; i < 80 && !gone(); i += 1) await new Promise((r) => setTimeout(r, 100));
  assert.ok(gone(), "the CLI still runs");
  const abort = new AbortController();
  setTimeout(() => abort.abort(), 1000);
  assert.deepEqual((await collect(runTurn({ prompt: "hi", ...a, executable: stub, firstSignMs: 1500, abort }))).map((e) => e.type), ["init"]);
  // Once the model began, this limit is over: an answer that takes longer than it comes whole.
  writeFileSync(join(a["home"], "stub-mode"), "slow");
  assert.equal((await collect(runTurn({ prompt: "hi", ...a, executable: stub, firstSignMs: 1500 }))).at(-1).type, "result");
});

test("an answer that is still on its way when the time is over never comes together with the sentence", async () => {
  const a = account();
  const events = [];
  for await (const e of runTurn({ prompt: "hi", ...a, executable: stub, firstSignMs: 1500 })) {
    events.push(e.kind ?? e.type);
    // The CLI answers at once, and the turn only gets to look at it after its time.
    if (e.type === "init") await new Promise((r) => setTimeout(r, 2000));
  }
  assert.deepEqual(events, ["init", "no_answer"]);
});

test("classify: sign-in problems and other failures get fixed sentences", () => {
  assert.equal(classify("Please run claude login").kind, "not_signed_in");
  assert.equal(classify("boom").kind, "failed");
  // A limit is said as a fact only where the program says it.
  for (const said of ["Claude AI usage limit reached|1900000000", "You've hit your usage limit", "You've hit your weekly limit · resets 3pm", "5-hour limit reached", "You've reached your Fable limit for this week", "You're out of extra usage"]) assert.equal(classify(said).kind, "usage_limit", said);
  assert.deepEqual(classify("API Error: 429", { status: "rejected", resetsAt: 1900000000 }), { kind: "usage_limit", message: "The subscription's usage limit is reached. Pick another provider until it resets.", resetsAt: 1900000000 });
  for (const said of ["429 too many requests", "rate_limit_error", "API rate limit reached", "You have hit your rate limit", "quota"]) assert.equal(classify(said, { status: "allowed" }).kind, "turned_down", said);
  assert.equal(classify("API Error", { status: "rejected", rateLimitType: "seven_day" }).kind, "usage_limit", "the window is named");
  // The two sentences and reports Claude Code 2.1.358 gives for a 429, with the plan's limit and without.
  assert.equal(classify("You've hit your 5-hour limit · resets 8:37pm (UTC)", { status: "rejected", resetsAt: 1798231038, rateLimitType: "five_hour" }).kind, "usage_limit");
  for (const limit of [{ status: "rejected", isUsingOverage: false }, undefined]) assert.equal(classify("API Error: Server is temporarily limiting requests (not your usage limit) · x", limit).kind, "failed", "it says itself that it is no limit of the plan");
  for (const said of ["API Error: 429", "success"]) assert.equal(classify(said, { status: "rejected" }).kind, "turned_down", said);
  for (const said of ["Context limit reached · /compact or /clear to continue", "529 overloaded_error", "The request was rejected"]) assert.equal(classify(said).kind, "failed", said);
  assert.ok(!JSON.stringify(classify("429 SECRET")).includes("SECRET"));
});

test("the MCP config file is accepted only inside the account's tmp, private, and a regular file", () => {
  const a = account();
  const ok = join(a.tmp, "c.json"); writeFileSync(ok, "{}", { mode: 0o600 });
  assert.equal(checkedConfigFile(ok, a.tmp), ok);
  const open = join(a.tmp, "o.json"); writeFileSync(open, "{}", { mode: 0o644 }); chmodSync(open, 0o644);
  assert.equal(checkedConfigFile(open, a.tmp), null, "group/world readable");
  const outside = join(a.root, "x.json"); writeFileSync(outside, "{}", { mode: 0o600 });
  assert.equal(checkedConfigFile(outside, a.tmp), null, "outside tmp");
  assert.equal(checkedConfigFile(join(a.tmp, "../home/../x.json"), a.tmp), null);
  assert.equal(checkedConfigFile(join(a.tmp, "missing.json"), a.tmp), null);
});

test("CLAUDE_CONFIG_DIR is the home itself, the directory the runner signs in to (slice 3a)", () => {
  // bins/cli-runner/src/spawn.rs runs `claude auth login` with CLAUDE_CONFIG_DIR=<home>; a turn reading <home>/.claude
  // would find no sign-in.
  const env = turnEnv({ home: "/homes/20001/claude", tmp: "/homes/20001/claude/.tmp" });
  assert.equal(env.CLAUDE_CONFIG_DIR, "/homes/20001/claude");
  assert.equal(env["HOME"], "/homes/20001/claude");
});
