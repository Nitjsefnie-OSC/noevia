#!/usr/bin/env node
// Synthetic verification for NOEVIA_NPU_TOOL_GATE_V1 (QA member only; zero Diary reads).
// Creates synthetic non-project QA chats, verifies live-web, casual narrowing, Diary/private
// 0-NPU-call lock, latency p50, and stopped-NPU fallback.
"use strict";
const { login } = require("./app-canary-lib.cjs");

function usage() {
  console.log([
    "Usage: verify-npu-tool-gate.cjs [live|fallback] --base-url URL --accounts-env PATH [options]",
    "",
    "Options / env:",
    "  --mode MODE            live or fallback (default: live)",
    "  --base-url URL         Public app base URL (or NOEVIA_BASE_URL)",
    "  --accounts-env PATH    Path to synthetic QA accounts env file (or NOEVIA_QA_ACCOUNTS_ENV)",
    "  --stats-url URL        NPU router proxy /stats URL (default: http://127.0.0.1:18097/stats or NOEVIA_NPU_STATS_URL)",
    "  -h, --help             Show this help and exit",
  ].join("\n"));
}

function parseArgs(argv) {
  const opts = {
    mode: "live",
    baseUrl: process.env.NOEVIA_BASE_URL || "",
    accountsEnv: process.env.NOEVIA_QA_ACCOUNTS_ENV || "",
    statsUrl: process.env.NOEVIA_NPU_STATS_URL || "http://127.0.0.1:18097/stats",
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") return { help: true };
    if (a === "--mode") opts.mode = argv[++i] || "";
    else if (a === "--base-url") opts.baseUrl = argv[++i] || "";
    else if (a === "--accounts-env") opts.accountsEnv = argv[++i] || "";
    else if (a === "--stats-url") opts.statsUrl = argv[++i] || "";
    else if (!a.startsWith("-")) opts.mode = a;
    else throw new Error("unknown argument: " + a);
  }
  if (!["live", "fallback"].includes(opts.mode)) {
    throw new Error("invalid mode: " + opts.mode + " (expected live or fallback)");
  }
  const missing = [];
  if (!opts.baseUrl) missing.push("--base-url / NOEVIA_BASE_URL");
  if (!opts.accountsEnv) missing.push("--accounts-env / NOEVIA_QA_ACCOUNTS_ENV");
  if (missing.length) throw new Error("missing required argument(s): " + missing.join(", "));
  opts.baseUrl = opts.baseUrl.replace(/\/+$/, "");
  return opts;
}

function percentile(arr, p) {
  if (!arr.length) return null;
  const s = [...arr].sort((a, b) => a - b);
  const idx = Math.min(s.length - 1, Math.max(0, Math.floor((p / 100) * (s.length - 1))));
  if (p === 50 && s.length % 2 === 0) return (s[s.length / 2 - 1] + s[s.length / 2]) / 2;
  return s[idx];
}

/** The values added between two stats answers. The proxy keeps only its latest 200, so a full list never gets longer. */
function newest(list, before, after) {
  const added = (after.classify_ok || 0) - (before.classify_ok || 0);
  return added > 0 ? (list || []).slice(-added) : [];
}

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

  const mode = opts.mode;
  const stats = async () => {
    const r = await fetch(opts.statsUrl, { signal: AbortSignal.timeout(3000) });
    if (!r.ok) throw new Error("stats HTTP " + r.status);
    return r.json();
  };
  const mkChat = async (s, tag) => {
    const id = `qa-npu-${tag}-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
    const r = await s.call("POST", "/api/chats", { id, title: `QA NPU ${tag}` });
    if (r.st === 200 || r.st === 201) return r.j?.id || r.j?.chat?.id || id;
    return id;
  };
  const delChat = async (s, id) => {
    try { await s.call("DELETE", `/api/chats/${encodeURIComponent(id)}`); } catch {}
  };

  (async () => {
    const s = await login({ baseUrl: opts.baseUrl, accountsEnv: opts.accountsEnv });
    const created = [];
    const check = (cond, msg) => {
      console.log((cond ? "PASS: " : "FAIL: ") + msg);
      if (!cond) process.exit(1);
    };

    try {
      if (mode === "fallback") {
        const cid = await mkChat(s, "fallback"); created.push(cid);
        const st0 = await stats();
        const t = await s.turn({ chatId: cid, history: [], message: "QA fallback check: reply with the single word FALLBACK_OK.", webMode: "auto", turnImageIds: [] }, 60000);
        const st1 = await stats();
        const errDelta = (st1.classify_err || 0) - (st0.classify_err || 0);
        const reqDelta = (st1.classify_reqs || 0) - (st0.classify_reqs || 0);
        check(
          t.st === 200 && (t.types.done || 0) >= 1 && (t.text.delta || "").trim().length > 0,
          `fallback chat succeeded: st=${t.st} ms=${t.ms} done=${t.types.done} reqDelta=${reqDelta} errDelta=${errDelta} reply=${JSON.stringify((t.text.delta || "").trim().slice(0, 60))}`
        );
        check(errDelta >= 1, `NPU proxy saw upstream unavailable during stopped-NPU fallback (errDelta=${errDelta})`);
        console.log("NPU_GATE_FALLBACK_PASS");
        return;
      }

      const st0 = await stats();

      // 1. Live-web question (keeps web tools)
      const cidWeb = await mkChat(s, "web"); created.push(cidWeb);
      const stWeb0 = await stats();
      const tWeb = await s.turn({
        chatId: cidWeb,
        history: [],
        message: "Search the web right now for the latest official Node.js 22 LTS release highlights and cite one source URL.",
        webMode: "auto",
        turnImageIds: [],
      }, 90000);
      const stWeb1 = await stats();
      const webNpuDelta = stWeb1.classify_ok - stWeb0.classify_ok;
      const webToolUsed = (tWeb.toolResults || []).some((r) => /web|search|fetch/i.test(r.name)) || (tWeb.types.tool || 0) > 0 || (tWeb.types.tool_call || 0) > 0 || (tWeb.types.sources || 0) > 0;
      console.log("WEB_TURN:", JSON.stringify({ st: tWeb.st, ms: tWeb.ms, npuDelta: webNpuDelta, types: tWeb.types, toolNames: (tWeb.toolResults || []).map((x) => x.name), toolsScopeSample: tWeb.samples.tools_scope }));
      check(tWeb.st === 200 && (tWeb.types.done || 0) >= 1, `live-web turn completed (st=${tWeb.st})`);
      check(webNpuDelta >= 1, `live-web turn called NPU s1-router (classify_ok delta=${webNpuDelta})`);
      check(webToolUsed, `live-web turn kept/used web tools (toolResults=${(tWeb.toolResults || []).map((x) => x.name).join(",")}, types=${Object.keys(tWeb.types).join(",")})`);

      // 2. Casual chat (narrows / strips web tools)
      const cidCas = await mkChat(s, "casual"); created.push(cidCas);
      const stCas0 = await stats();
      const tCas = await s.turn({
        chatId: cidCas,
        history: [],
        message: "Tell me a short one-sentence joke about penguins.",
        webMode: "auto",
        turnImageIds: [],
      }, 60000);
      const stCas1 = await stats();
      const casNpuDelta = stCas1.classify_ok - stCas0.classify_ok;
      const casToolUsed = (tCas.toolResults || []).length > 0 || (tCas.types.tool || 0) > 0 || (tCas.types.tool_call || 0) > 0;
      console.log("CASUAL_TURN:", JSON.stringify({ st: tCas.st, ms: tCas.ms, npuDelta: casNpuDelta, types: tCas.types, toolCount: (tCas.toolResults || []).length, toolsScopeSample: tCas.samples.tools_scope }));
      check(tCas.st === 200 && (tCas.types.done || 0) >= 1, `casual turn completed (st=${tCas.st})`);
      check(casNpuDelta >= 1, `casual turn called NPU s1-router (classify_ok delta=${casNpuDelta})`);
      check(!casToolUsed, `casual turn narrowed cleanly with zero tool/web calls (toolCount=${(tCas.toolResults || []).length})`);

      // 3. Diary / private local-only turn (ZERO NPU calls, stays strictly local)
      const cidDia = await mkChat(s, "diary-local"); created.push(cidDia);
      const stDia0 = await stats();
      const tDia = await s.turn({
        chatId: cidDia,
        history: [],
        message: "Please stay local and offline-only (personal diary style): write one calm sentence about finishing a milestone.",
        webMode: "auto",
        turnImageIds: [],
      }, 60000);
      const stDia1 = await stats();
      const diaNpuReqDelta = stDia1.classify_reqs - stDia0.classify_reqs;
      const diaToolUsed = (tDia.toolResults || []).length > 0 || (tDia.types.tool || 0) > 0 || (tDia.types.tool_call || 0) > 0;
      console.log("DIARY_PRIVATE_TURN:", JSON.stringify({ st: tDia.st, ms: tDia.ms, npuReqDelta: diaNpuReqDelta, types: tDia.types, toolCount: (tDia.toolResults || []).length, toolsScopeSample: tDia.samples.tools_scope }));
      check(tDia.st === 200 && (tDia.types.done || 0) >= 1, `Diary/private turn completed locally (st=${tDia.st})`);
      check(diaNpuReqDelta === 0, `Diary/private turn made ZERO NPU calls (classify_reqs delta=${diaNpuReqDelta})`);
      check(!diaToolUsed, `Diary/private turn used ZERO web/external tools (toolCount=${(tDia.toolResults || []).length})`);

      // 4. Seven quick casual turns for stable p50 latency measurement (n >= 9 total)
      const cidLat = await mkChat(s, "latency"); created.push(cidLat);
      for (const prompt of [
        "Reply with the single word ALPHA.",
        "Reply with the single word BETA.",
        "Reply with the single word GAMMA.",
        "Reply with the single word DELTA.",
        "Reply with the single word EPSILON.",
        "Reply with the single word ZETA.",
        "Reply with the single word ETA.",
      ]) {
        const tq = await s.turn({ chatId: cidLat, history: [], message: prompt, webMode: "auto", turnImageIds: [] }, 60000);
        check(tq.st === 200 && (tq.types.done || 0) >= 1, `latency sample turn ok (${tq.ms}ms)`);
      }

      const stEnd = await stats();
      const newLats = newest(stEnd.latencies_ms, st0, stEnd);
      const newS1 = newest(stEnd.s1_ms, st0, stEnd);
      const p50Proxy = percentile(newLats, 50);
      const p95Proxy = percentile(newLats, 95);
      const p50S1 = percentile(newS1, 50);
      console.log("LATENCY_SUMMARY:", JSON.stringify({
        samples: newLats.length,
        latencies_ms: newLats,
        s1_ms: newS1,
        p50_proxy_ms: p50Proxy !== null ? Number(p50Proxy.toFixed(2)) : null,
        p95_proxy_ms: p95Proxy !== null ? Number(p95Proxy.toFixed(2)) : null,
        p50_s1_ms: p50S1 !== null ? Number(p50S1.toFixed(2)) : null,
        rejected_peer: stEnd.rejected_peer,
        stats_keys: Object.keys(stEnd),
      }));
      check(
        newLats.length >= 7 && p50Proxy !== null && p50Proxy <= 25.0,
        `NPU gate added latency p50_proxy=${p50Proxy?.toFixed(2)}ms p95_proxy=${p95Proxy?.toFixed(2)}ms p50_s1=${p50S1?.toFixed(2)}ms (n=${newLats.length})`
      );
      console.log("NPU_GATE_LIVE_VERIFY_PASS");
    } finally {
      for (const id of created) await delChat(s, id);
    }
  })().catch((e) => {
    console.error("FAIL:", e.message || e);
    process.exit(1);
  });
}

module.exports = { parseArgs, percentile, newest };
