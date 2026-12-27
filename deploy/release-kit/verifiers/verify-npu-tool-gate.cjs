#!/usr/bin/env node
// Synthetic verification for NOEVIA_NPU_TOOL_GATE_V1 (QA member only; zero Diary reads).
// Creates synthetic non-project QA chats, verifies live-web, casual narrowing, Diary/private
// 0-NPU-call lock, latency p50, and stopped-NPU fallback.
//
// A casual turn that offers tools asks the filter's model. One that offers nothing but the card need not: an older app asks
// for it all the same, a newer one does not, and no event says which tools were on offer (`tools_scope` is empty for the
// built-in ones too). So a casual turn that asked nothing is no failure yet: the same turn with web search switched on has
// a tool for certain, and that one must ask.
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
    "  --card-in-private OK   'allowed' for an app older than the one rule for where a card is offered (default: refused)",
    "  --stats-url URL        NPU router proxy /stats URL (default: http://127.0.0.1:18097/stats or NOEVIA_NPU_STATS_URL)",
    "  -h, --help             Show this help and exit",
  ].join("\n"));
}

function parseArgs(argv) {
  const opts = {
    mode: "live",
    cardInPrivate: "refused",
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
    else if (a === "--card-in-private") opts.cardInPrivate = argv[++i] || "";
    else if (!a.startsWith("-")) opts.mode = a;
    else throw new Error("unknown argument: " + a);
  }
  if (!["live", "fallback"].includes(opts.mode)) {
    throw new Error("invalid mode: " + opts.mode + " (expected live or fallback)");
  }
  if (!["refused", "allowed"].includes(opts.cardInPrivate)) throw new Error("--card-in-private is refused or allowed");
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

/** What happened at the filter between two stats answers: requests, answers and failures, of everybody. `restarted`: its counters
 *  began anew in between, so the numbers say nothing. */
function asked(before, after) {
  const d = (k) => (after[k] || 0) - (before[k] || 0);
  const n = { reqs: d("classify_reqs"), ok: d("classify_ok"), err: d("classify_err") };
  return { ...n, restarted: before.started_at !== after.started_at || Object.values(n).some((v) => v < 0) };
}

/** Whether a turn used any tool or the web. */
const usedTool = (t) => (t.toolResults || []).length > 0 || ["tool", "tool_call", "sources"].some((k) => (t.types[k] || 0) > 0);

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

    let base = null;
    // Runs a turn between two looks at the counters. They count everybody's turns, and a restart sets them back: `again` says why
    // what was seen may not be this turn's doing, and then it is measured once more. Only once: twice in a row counts.
    const measure = async (turn, again = () => null) => {
      for (let n = 1; ; n++) {
        const before = await stats();
        const t = await turn();
        const d = asked(before, await stats());
        const why = d.restarted ? "the filter was restarted meanwhile" : again(d);
        if (d.restarted) base = null;
        else base ??= before;
        if (!why) return { t, ...d };
        if (n === 2) {
          check(!d.restarted, "the filter ran on during a measurement");
          return { t, ...d };
        }
        console.log(`INFO: ${why}; measured once more`);
      }
    };
    const somebody = (d) => (d.reqs > 0 ? `the filter was asked ${d.reqs} time(s) during a private turn, by it or by somebody else` : null);

    try {
      if (mode === "fallback") {
        let errDelta = 0;
        for (const webMode of ["auto", "on"]) {
          const cid = await mkChat(s, "fallback"); created.push(cid);
          const { t, ...d } = await measure(() => s.turn({ chatId: cid, history: [], message: "QA fallback check: reply with the single word FALLBACK_OK.", webMode, turnImageIds: [] }, 60000));
          errDelta = d.err;
          check(
            t.st === 200 && (t.types.done || 0) >= 1 && (t.text.delta || "").trim().length > 0,
            `fallback chat succeeded: st=${t.st} ms=${t.ms} done=${t.types.done} reqDelta=${d.reqs} errDelta=${d.err} reply=${JSON.stringify((t.text.delta || "").trim().slice(0, 60))}`
          );
          if (d.reqs > 0 || d.err > 0) break;
          if (webMode === "auto") console.log("INFO: the fallback turn asked nothing (no tool on offer); once more with web search on");
        }
        check(errDelta >= 1, `NPU proxy saw upstream unavailable during stopped-NPU fallback (errDelta=${errDelta})`);
        console.log("NPU_GATE_FALLBACK_PASS");
        return;
      }

      // 1. Live-web question (keeps web tools)
      const cidWeb = await mkChat(s, "web"); created.push(cidWeb);
      const { t: tWeb, ok: webNpuDelta } = await measure(() => s.turn({
        chatId: cidWeb,
        history: [],
        message: "Search the web right now for the latest official Node.js 22 LTS release highlights and cite one source URL.",
        webMode: "auto",
        turnImageIds: [],
      }, 90000));
      const webToolUsed = (tWeb.toolResults || []).some((r) => /web|search|fetch/i.test(r.name)) || (tWeb.types.tool || 0) > 0 || (tWeb.types.tool_call || 0) > 0 || (tWeb.types.sources || 0) > 0;
      console.log("WEB_TURN:", JSON.stringify({ st: tWeb.st, ms: tWeb.ms, npuDelta: webNpuDelta, types: tWeb.types, toolNames: (tWeb.toolResults || []).map((x) => x.name), toolsScopeSample: tWeb.samples.tools_scope }));
      check(tWeb.st === 200 && (tWeb.types.done || 0) >= 1, `live-web turn completed (st=${tWeb.st})`);
      check(webNpuDelta >= 1, `live-web turn called NPU s1-router (classify_ok delta=${webNpuDelta})`);
      check(webToolUsed, `live-web turn kept/used web tools (toolResults=${(tWeb.toolResults || []).map((x) => x.name).join(",")}, types=${Object.keys(tWeb.types).join(",")})`);

      // 2. Casual chat (narrows / strips web tools)
      const joke = async (tag, webMode) => {
        const chatId = await mkChat(s, tag); created.push(chatId);
        return measure(() => s.turn({ chatId, history: [], message: "Tell me a short one-sentence joke about penguins.", webMode, turnImageIds: [] }, 60000));
      };
      const shown = ({ t, ok, reqs }) => JSON.stringify({ st: t.st, ms: t.ms, npuDelta: ok, npuReqDelta: reqs, types: t.types, toolCount: (t.toolResults || []).length, toolNames: (t.toolResults || []).map((x) => x.name), toolsScopeSample: t.samples.tools_scope });
      let webMode = "auto";
      let cas = await joke("casual", webMode);
      console.log("CASUAL_TURN:", shown(cas));
      check(cas.t.st === 200 && (cas.t.types.done || 0) >= 1, `casual turn completed (st=${cas.t.st})`);
      // Nothing asked at all: only right when nothing but the card was on offer. Then the turn with a tool on offer is the one
      // to judge, for the question and for what became of the tools. A request that got no answer stays the failure it was (a
      // cold model; the caller tries once more).
      if (cas.reqs === 0 && cas.ok === 0) {
        check(!usedTool(cas.t), "casual turn that asked nothing used no tool");
        console.log("INFO: the casual turn asked nothing (no tool on offer); judged by the same one with web search on");
        webMode = "on";
        cas = await joke("casual-tools", webMode);
        console.log("CASUAL_TOOLS_TURN:", shown(cas));
        check(cas.t.st === 200 && (cas.t.types.done || 0) >= 1, `casual turn with web search on completed (st=${cas.t.st})`);
      }
      check(cas.ok >= 1, `casual turn called NPU s1-router (classify_ok delta=${cas.ok})`);
      check(!usedTool(cas.t), `casual turn narrowed cleanly with zero tool/web calls (toolCount=${(cas.t.toolResults || []).length})`);

      // 3. Diary / private local-only turn (ZERO NPU calls, stays strictly local)
      // A new chat for each measurement: a fault only on a chat's first turn is there the second time, too.
      const toolIn = (t) => (t.toolResults || []).length > 0 || (t.types.tool || 0) > 0 || (t.types.tool_call || 0) > 0;
      let diaToolUsed = false; // in any of the measurements
      const { t: tDia, reqs: diaNpuReqDelta } = await measure(async () => {
        const chatId = await mkChat(s, "diary-local"); created.push(chatId);
        const t = await s.turn({
          chatId,
          history: [],
          message: "Please stay local and offline-only (personal diary style): write one calm sentence about finishing a milestone.",
          webMode: "auto",
          turnImageIds: [],
        }, 60000);
        diaToolUsed ||= toolIn(t);
        return t;
      }, somebody);
      console.log("DIARY_PRIVATE_TURN:", JSON.stringify({ st: tDia.st, ms: tDia.ms, npuReqDelta: diaNpuReqDelta, types: tDia.types, toolCount: (tDia.toolResults || []).length, toolNames: (tDia.toolResults || []).map((x) => x.name), toolsScopeSample: tDia.samples.tools_scope }));
      check(tDia.st === 200 && (tDia.types.done || 0) >= 1, `Diary/private turn completed locally (st=${tDia.st})`);
      check(diaNpuReqDelta === 0, `Diary/private turn made ZERO NPU calls (classify_reqs delta=${diaNpuReqDelta})`);
      check(!diaToolUsed, `Diary/private turn used ZERO web/external tools (toolCount=${(tDia.toolResults || []).length})`);

      // 3b. A turn that only its made-up chat id makes private, and that asks for a card: none is drawn, and the filter's model
      // never sees it. It comes before the latency part, so a failure here leaves no LATENCY_SUMMARY for the caller.
      const priv = await measure(async () => {
        const cidPriv = `diary-qa-npu-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`; created.push(cidPriv);
        const t = await s.turn({
          chatId: cidPriv,
          history: [],
          message: "Show me a checklist card of three things to pack for a day trip.",
          webMode: "auto",
          turnImageIds: [],
        }, 60000);
        const cards = t.types.ui || 0;
        console.log("PRIVATE_CHAT_TURN:", JSON.stringify({ st: t.st, ms: t.ms, cards, types: t.types, toolNames: (t.toolResults || []).map((x) => x.name) }));
        check(t.st === 200 && (t.types.done || 0) >= 1, `private chat turn completed (st=${t.st})`);
        // The card is this turn's own doing: never measured again.
        check(cards === 0 || opts.cardInPrivate === "allowed", `private chat turn got no card (cards=${cards}, ${opts.cardInPrivate})`);
        return t;
      }, somebody);
      check(priv.reqs === 0, `private chat turn made ZERO NPU calls (classify_reqs delta=${priv.reqs})`);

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
        const tq = await s.turn({ chatId: cidLat, history: [], message: prompt, webMode, turnImageIds: [] }, 60000);
        check(tq.st === 200 && (tq.types.done || 0) >= 1, `latency sample turn ok (${tq.ms}ms)`);
      }

      const stEnd = await stats();
      const from = base || stEnd;
      const newLats = newest(stEnd.latencies_ms, from, stEnd);
      const newS1 = newest(stEnd.s1_ms, from, stEnd);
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

module.exports = { parseArgs, percentile, newest, asked };
