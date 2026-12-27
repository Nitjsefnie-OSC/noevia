#!/usr/bin/env node
// App canary: exercises the live web app as the QA member (synthetic QA project only).
// Runs four real-app turns (thinking, vision best-of-3, tool read, rerank with TEI delta)
// plus a synthetic embedding probe and web rerank-warning log check.
// Deletes the chats it made, also when it fails halfway.
// Prints one JSON line (no ids, no secrets); exit 0 only if all checks pass.
"use strict";
const { spawnSync } = require("child_process");
const { login, ownChats } = require("./app-canary-lib.cjs");

function usage() {
  console.log([
    "Usage: app-canary.cjs --base-url URL --accounts-env PATH --tei-url URL --embed-url URL [options]",
    "",
    "Options / env:",
    "  --base-url URL         Public app base URL (or NOEVIA_BASE_URL)",
    "  --accounts-env PATH    Synthetic QA accounts env file (or NOEVIA_QA_ACCOUNTS_ENV)",
    "  --tei-url URL          TEI reranker base URL for /metrics and /rerank (or NOEVIA_TEI_URL)",
    "  --embed-url URL        Embedding server base URL for /v1/embeddings (or NOEVIA_EMBED_URL)",
    "  --embed-model NAME     Embedding model name (default: nomic-embed-text-v1, or NOEVIA_EMBED_MODEL)",
    "  --project-name NAME    QA canary project name (default: QA engine1 canary)",
    "  --ssh-target HOST      SSH target for web container log check (or NOEVIA_SSH_TARGET)",
    "  --web-container NAME   Web container name (default: cowork-web-1)",
    "  -h, --help             Show this help and exit",
  ].join("\n"));
}

function parseArgs(argv) {
  const opts = {
    baseUrl: process.env.NOEVIA_BASE_URL || "",
    accountsEnv: process.env.NOEVIA_QA_ACCOUNTS_ENV || "",
    teiUrl: process.env.NOEVIA_TEI_URL || "",
    embedUrl: process.env.NOEVIA_EMBED_URL || "",
    embedModel: process.env.NOEVIA_EMBED_MODEL || "nomic-embed-text-v1",
    projectName: process.env.NOEVIA_CANARY_PROJECT || "QA engine1 canary",
    sshTarget: process.env.NOEVIA_SSH_TARGET || "",
    webContainer: process.env.NOEVIA_WEB_CONTAINER || "cowork-web-1",
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") return { help: true };
    if (a === "--base-url") opts.baseUrl = argv[++i] || "";
    else if (a === "--accounts-env") opts.accountsEnv = argv[++i] || "";
    else if (a === "--tei-url") opts.teiUrl = argv[++i] || "";
    else if (a === "--embed-url") opts.embedUrl = argv[++i] || "";
    else if (a === "--embed-model") opts.embedModel = argv[++i] || "";
    else if (a === "--project-name") opts.projectName = argv[++i] || "";
    else if (a === "--ssh-target") opts.sshTarget = argv[++i] || "";
    else if (a === "--web-container") opts.webContainer = argv[++i] || "";
    else throw new Error("unknown argument: " + a);
  }
  const missing = [];
  if (!opts.baseUrl) missing.push("--base-url / NOEVIA_BASE_URL");
  if (!opts.accountsEnv) missing.push("--accounts-env / NOEVIA_QA_ACCOUNTS_ENV");
  if (!opts.teiUrl) missing.push("--tei-url / NOEVIA_TEI_URL");
  if (!opts.embedUrl) missing.push("--embed-url / NOEVIA_EMBED_URL");
  if (missing.length) throw new Error("missing required argument(s): " + missing.join(", "));
  opts.baseUrl = opts.baseUrl.replace(/\/+$/, "");
  opts.teiUrl = opts.teiUrl.replace(/\/+$/, "");
  opts.embedUrl = opts.embedUrl.replace(/\/+$/, "");
  return opts;
}

const norm = (a) => a.trim().replace(/[.!*`"' ]+$/g, "").replace(/^[*`"' ]+/g, "").trim().toLowerCase();
const NEG = /\b(not|no|never|isn't|is not|cannot|can't|unable|unknown|doesn't|does not)\b/i;
const factOk = (a, re) => {
  const hit = a.split(/(?<=[.!?])\s+|\n+/).filter((x) => re.test(x));
  return hit.length > 0 && hit.every((x) => !NEG.test(x));
};

module.exports = { parseArgs, norm, factOk };

if (require.main === module) {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error("error: " + e.message);
    usage();
    process.exit(2);
  }
  if (opts.help) {
    usage();
    process.exit(0);
  }

  const teiGet = async () => (await (await fetch(opts.teiUrl + "/metrics", { signal: AbortSignal.timeout(10000) })).text());
  const teiRe = /^te_request_count\{method="batch"\} (\d+)/m;
  const teiWarm = async () => {
    const r = await fetch(opts.teiUrl + "/rerank", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ query: "capital of France", texts: ["Paris is the capital of France.", "Bananas are yellow."] }),
      signal: AbortSignal.timeout(30000),
    });
    if (!r.ok) throw new Error("TEI warmup rerank " + r.status);
  };
  const tei = async () => {
    let m = teiRe.exec(await teiGet());
    if (!m) { await teiWarm(); m = teiRe.exec(await teiGet()); }
    if (!m) throw new Error("TEI metric sample missing");
    return +m[1];
  };
  const rerankWarnings = (since) => {
    const script = `out=$(docker logs --since ${since} ${opts.webContainer} 2>&1) || exit 7; n=$(printf '%s\\n' "$out" | grep -c '\\[rag\\] rerank'); echo "count=$n"`;
    const r = opts.sshTarget
      ? spawnSync("timeout", ["60", "ssh", opts.sshTarget, script], { encoding: "utf8" })
      : spawnSync("sh", ["-c", script], { encoding: "utf8" });
    const m = /^count=(\d+)$/m.exec(String(r.stdout));
    if (r.status !== 0 || !m) throw new Error("web log check failed (status " + r.status + ")");
    return +m[1];
  };

  let chats = null;
  const cleanUp = async () => (chats ? chats.remove() : { made: 0, left: 0 });
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.once(signal, () => { cleanUp().finally(() => process.exit(1)); });
  }

  (async () => {
    const s = await login({ baseUrl: opts.baseUrl, accountsEnv: opts.accountsEnv });
    const o = {};
    let ok = true;
    const p = ((await s.call("GET", "/api/workspace")).j?.projects || []).find((x) => x.name === opts.projectName);
    const img = (p?.assets || []).find((a) => a.name === "qa-engine1-red.png")?.id;
    if (!p || !img) throw new Error("QA project or image missing");
    chats = ownChats(s, p.id);
    const setEffort = async (v) => {
      const r = await s.call("POST", `/api/projects/${encodeURIComponent(p.id)}/config`, { reasoningEffort: v });
      if (r.st !== 200) throw new Error("effort set " + r.st);
    };
    const prevEffort = ["low", "high"].includes(p.reasoningEffort) ? p.reasoningEffort : null;
    const VISION_SAMPLING = { temperature: 0, top_k: 1 };
    const isVisionSampling = (v) => Boolean(v && typeof v === "object" && v.temperature === 0 && v.top_k === 1 && Object.keys(v).length === 2);
    const setSampling = async (v) => {
      const r = await s.call("POST", `/api/projects/${encodeURIComponent(p.id)}/config`, { sampling: v });
      if (r.st !== 200) throw new Error("sampling set " + r.st);
    };
    let prevSampling = p.sampling && typeof p.sampling === "object" ? p.sampling : null;
    let samplingRecoveredAtStartup = false;
    if (isVisionSampling(prevSampling)) {
      await setSampling(null);
      prevSampling = null;
      samplingRecoveredAtStartup = true;
    }
    const run = async (key, body, check, runOpts = {}) => {
      o[key] = { pass: false, attempts: [] };
      const maxN = runOpts.attempts || 2;
      for (let n = 0; n < maxN && (runOpts.all || !o[key].pass); n++) {
        const a = await tei();
        const chatId = await chats.make();
        const t = await s.turn({ projectId: p.id, chatId, history: [], ...body }, 120000);
        const d = (await tei()) - a;
        const ans = t.text.delta || "";
        const done = (t.types.done || 0) > 0;
        const pass = t.st === 200 && done && !t.err && check(t, ans, d);
        const tool = t.toolResults.map((r) => r.name).join(",") || null;
        o[key].attempts.push({
          pass, st: t.st, ms: t.ms, done,
          reasoning: t.types.reasoning || 0, tool, tei: d,
          head: ans.replace(/\s+/g, " ").slice(0, 80), len: ans.length,
          answer: ans.replace(/\s+/g, " ").slice(-80), err: t.err,
        });
        o[key].pass = o[key].pass || pass;
      }
      if (runOpts.all) {
        o[key].passes = o[key].attempts.filter((x) => x.pass).length;
        o[key].of = maxN;
      }
      ok = ok && o[key].pass;
    };
    {
      const r = { pass: false };
      try {
        const x = await fetch(opts.embedUrl + "/v1/embeddings", {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ model: opts.embedModel, input: "canary embed probe" }),
          signal: AbortSignal.timeout(30000),
        });
        const j = await x.json().catch(() => ({}));
        r.st = x.status;
        r.dim = j?.data?.[0]?.embedding?.length || 0;
        r.pass = x.status === 200 && r.dim > 0;
      } catch (e) {
        r.err = String(e.message || e).slice(0, 80);
      }
      o.embed = r;
      ok = ok && r.pass;
    }
    try {
      if (prevEffort !== "high") await setEffort("high");
      await run(
        "thinking",
        { message: "QA canary: think it through, then answer: what is 12 + 7? Answer with the number only.", turnImageIds: [] },
        (t, a) => (t.types.reasoning || 0) > 0 && norm(a) === "19"
      );
    } finally {
      if (prevEffort !== "high") {
        try { await setEffort(prevEffort); } catch (e) {
          o.thinking = o.thinking || { pass: false, attempts: [] };
          o.thinking.effortRestoreError = String(e.message || e);
          o.thinking.pass = false;
          ok = false;
        }
      }
      o.thinking && (o.thinking.effort = "high(was " + (prevEffort || "default") + ")");
    }
    try {
      await setSampling(VISION_SAMPLING);
      await run(
        "vision",
        { message: "QA canary: what is the main colour of the attached QA image? Answer with one word: the colour.", turnImageIds: [img] },
        (t, a) => norm(a) === "red",
        { all: true, attempts: 3 }
      );
    } finally {
      try { await setSampling(prevSampling); } catch (e) {
        o.vision = o.vision || { pass: false, attempts: [] };
        o.vision.samplingRestoreError = String(e.message || e);
        o.vision.pass = false;
        ok = false;
      }
      if (o.vision) {
        o.vision.sampling = "temp=0,top_k=1(was " + (prevSampling ? JSON.stringify(prevSampling) : "default") + ")";
        if (samplingRecoveredAtStartup) o.vision.samplingRecoveredAtStartup = true;
      }
    }
    await run(
      "tool",
      { message: "QA canary: use your project document tool to read qa-engine1-facts.md, then tell me the name of the QA test harbor.", turnImageIds: [], turnToolboxes: ["project-docs"] },
      (t, a) => t.toolResults.some((r) => /project/.test(r.name) && /read/.test(r.name) && r.text.includes("qa-engine1-facts.md") && /Grey Lantern Bay/.test(r.text)) && factOk(a, /grey lantern bay/i)
    );
    const since = new Date(Date.now() - 2000).toISOString().replace(/\.\d+Z$/, "Z");
    await run(
      "rerank",
      { message: "QA canary: in the QA harbor log, what is the QA lighthouse keeper codeword?", turnImageIds: [] },
      (t, a, d) => d >= 1 && factOk(a, /AMBER-FALCON-42/)
    );
    o.rerank.webRerankWarnings = rerankWarnings(since);
    if (o.rerank.webRerankWarnings !== 0) { o.rerank.pass = false; ok = false; }
    o.chats = await cleanUp();
    console.log(JSON.stringify({ app: ok ? "PASS" : "FAIL", ...o }));
    process.exit(ok ? 0 : 1);
  })().catch(async (e) => {
    const left = await cleanUp();
    console.log(JSON.stringify({ app: "FAIL", err: String(e.message || e), chats: left }));
    process.exit(1);
  });
}
