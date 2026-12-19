#!/usr/bin/env node
// n8n-browser-canary.cjs: real-browser canary for the n8n overlay (<BASE>/app/n8n/).
// Why: status-code-only post checks missed a blank page where /app/n8n/assets/* and /static/*
// returned index.html as text/html (the browser refused the module scripts). This drives
// headless chromium and checks what a user would actually get.
// READ-ONLY: only password login (as the synthetic QA accounts) and GETs. Never prints cookies,
// page text or the accounts file.
//
// Env / options:
//   --base-url URL / N8N_CANARY_BASE         Public app base URL (required unless --help)
//   --accounts-env PATH / N8N_CANARY_ACCOUNTS Accounts env file (required unless N8N_CANARY_NOLOGIN=1)
//   --shot PATH / N8N_CANARY_SHOT            Screenshot path (default: <script dir>/n8n-canary-last.png)
//   --wait-s N / N8N_CANARY_WAIT_S           Render wait in seconds (default: 60)
//   --nologin / N8N_CANARY_NOLOGIN=1         Stub mode (uses x-stub-role header: admin|member|none)
//   --playwright-path PATH / PLAYWRIGHT_CORE_PATH Optional path to playwright-core module
//   --chrome-path PATH / N8N_CANARY_CHROME   Optional Chromium executable path
//   --libs-path PATH / N8N_CANARY_LIBS       Optional extra LD_LIBRARY_PATH dir for Chromium
//   -h, --help                               Show this help and exit
// Output: one `N8N_CANARY CHECK <id> PASS|FAIL <counts>` line per check, then
// `N8N_CANARY PASS|FAIL|SKIP ...`. Exit 0 PASS/SKIP, 1 FAIL.
"use strict";
const fs = require("fs");
const path = require("path");

function usage() {
  console.log([
    "Usage: n8n-browser-canary.cjs --base-url URL [--accounts-env PATH] [options]",
    "",
    "Options / env:",
    "  --base-url URL         Public app base URL (or N8N_CANARY_BASE)",
    "  --accounts-env PATH    Synthetic QA accounts env file (or N8N_CANARY_ACCOUNTS)",
    "  --shot PATH            Screenshot output path (or N8N_CANARY_SHOT)",
    "  --wait-s N             Render wait timeout in seconds (default: 60, or N8N_CANARY_WAIT_S)",
    "  --nologin              Stub mode without login (or N8N_CANARY_NOLOGIN=1)",
    "  --playwright-path PATH Optional path to playwright-core module (or PLAYWRIGHT_CORE_PATH)",
    "  --chrome-path PATH     Optional Chromium executable path (or N8N_CANARY_CHROME)",
    "  --libs-path PATH       Optional LD_LIBRARY_PATH dir for Chromium (or N8N_CANARY_LIBS)",
    "  -h, --help             Show this help and exit",
  ].join("\n"));
}

function parseArgs(argv) {
  const opts = {
    baseUrl: process.env.N8N_CANARY_BASE || "",
    nologin: process.env.N8N_CANARY_NOLOGIN === "1",
    accountsEnv: process.env.N8N_CANARY_ACCOUNTS || "",
    shot: process.env.N8N_CANARY_SHOT || path.join(__dirname, "n8n-canary-last.png"),
    waitMs: (Number(process.env.N8N_CANARY_WAIT_S) || 60) * 1000,
    playwrightPath: process.env.PLAYWRIGHT_CORE_PATH || "playwright-core",
    chromePath: process.env.N8N_CANARY_CHROME || "",
    libsPath: process.env.N8N_CANARY_LIBS || "",
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") return { help: true };
    if (a === "--base-url") opts.baseUrl = argv[++i] || "";
    else if (a === "--accounts-env") opts.accountsEnv = argv[++i] || "";
    else if (a === "--shot") opts.shot = argv[++i] || "";
    else if (a === "--wait-s") opts.waitMs = (Number(argv[++i]) || 60) * 1000;
    else if (a === "--nologin") opts.nologin = true;
    else if (a === "--playwright-path") opts.playwrightPath = argv[++i] || "";
    else if (a === "--chrome-path") opts.chromePath = argv[++i] || "";
    else if (a === "--libs-path") opts.libsPath = argv[++i] || "";
    else throw new Error("unknown argument: " + a);
  }
  const missing = [];
  if (!opts.baseUrl) missing.push("--base-url / N8N_CANARY_BASE");
  if (!opts.nologin && !opts.accountsEnv) missing.push("--accounts-env / N8N_CANARY_ACCOUNTS");
  if (missing.length) throw new Error("missing required argument(s): " + missing.join(", "));
  opts.baseUrl = opts.baseUrl.replace(/\/+$/, "");
  return opts;
}

// ---- pure check functions (exported; selftests can drive the same ones) ----
const MIME_RE = /MIME type|Refused to (execute|apply)|Failed to load module script|is not a valid JavaScript MIME/i;
const ASSET_RE = /^\/app\/n8n\/(assets|static)\//;
const RENDER_SEL = [
  '[data-test-id="signin-form"]',
  '[data-test-id="setup-form"]',
  '[data-test-id="auth-form"]',
  '[data-test-id^="main-sidebar"]',
  '[data-test-id="home-project"]',
].join(",");

function checkConsole(msgs) {
  const bad = msgs.filter((m) => MIME_RE.test(m));
  return { pass: bad.length === 0, detail: `mime_errors=${bad.length} errors_total=${msgs.length}` };
}
function checkAssets(resps, failed) {
  const rel = resps.filter((r) => {
    try { return ASSET_RE.test(new URL(r.url).pathname); } catch (_) { return false; }
  });
  const badStatus = rel.filter((r) => r.status !== 200).length;
  const html = rel.filter((r) => /text\/html/i.test(r.ct || "")).length;
  const noct = rel.filter((r) => !r.ct).length;
  const pass = rel.length > 0 && badStatus === 0 && html === 0 && noct === 0 && failed.length === 0;
  return { pass, detail: `assets=${rel.length} non200=${badStatus} text_html=${html} no_content_type=${noct} requestfailed=${failed.length}` };
}
function checkHealthz(status, ct, bodyIsJson) {
  const pass = status === 200 && /json/i.test(ct || "") && bodyIsJson;
  return { pass, detail: `status=${status} json_ct=${/json/i.test(ct || "")} json_body=${bodyIsJson}` };
}
function checkAuth(memberStatus, anonStatus) {
  return { pass: memberStatus === 403 && anonStatus === 401, detail: `member=${memberStatus} (want 403) anon=${anonStatus} (want 401)` };
}
function switcherTabs(texts) {
  return { noevia: texts.some((t) => /^noevia$/i.test(t)), n8n: texts.some((t) => /^n8n$/i.test(t)) };
}
function checkSwitcher(adminTexts, memberTexts) {
  const a = switcherTabs(adminTexts), m = switcherTabs(memberTexts);
  return { pass: a.noevia && a.n8n && !m.noevia && !m.n8n, detail: `admin(noevia=${a.noevia} n8n=${a.n8n}) member(noevia=${m.noevia} n8n=${m.n8n})` };
}
function checkSwitcherOff(adminTexts) {
  const a = switcherTabs(adminTexts);
  return { pass: !a.n8n, detail: `admin_n8n_tab=${a.n8n} (want false while n8n is off)` };
}
function checkRender(r) {
  const pass = r.appChildren > 0 && r.visible && (/n8n/i.test(r.title || "") || r.testid > 0);
  return { pass, detail: `app_children=${r.appChildren} title_has_n8n=${/n8n/i.test(r.title || "")} testid_elements=${r.testid} visible=${r.visible}` };
}

module.exports = {
  parseArgs, MIME_RE, ASSET_RE, RENDER_SEL,
  checkConsole, checkAssets, checkHealthz, checkAuth,
  checkSwitcher, checkSwitcherOff, checkRender, switcherTabs,
};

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
  main(opts).then(
    (code) => process.exit(code),
    (e) => {
      console.log(`N8N_CANARY FAIL error=${String((e && e.message) || e).split("\n")[0].slice(0, 160)}`);
      process.exit(1);
    }
  );
}

async function main(opts) {
  if (opts.libsPath && (!process.env.LD_LIBRARY_PATH || !process.env.LD_LIBRARY_PATH.includes(opts.libsPath))) {
    const r = require("child_process").spawnSync(process.execPath, process.argv.slice(1), {
      stdio: "inherit",
      env: { ...process.env, LD_LIBRARY_PATH: opts.libsPath + (process.env.LD_LIBRARY_PATH ? ":" + process.env.LD_LIBRARY_PATH : "") },
    });
    return r.status == null ? 1 : r.status;
  }
  const { chromium } = require(opts.playwrightPath);
  const BASE = opts.baseUrl;
  const baseHost = new URL(BASE).host;
  let creds = {};
  if (!opts.nologin) {
    creds = Object.fromEntries(
      fs.readFileSync(opts.accountsEnv, "utf8")
        .split("\n")
        .filter((l) => l.includes("=") && !l.trimStart().startsWith("#"))
        .map((l) => [l.slice(0, l.indexOf("=")).trim(), l.slice(l.indexOf("=") + 1).trim().replace(/^["']|["']$/g, "")])
    );
  }
  const results = [];
  const rec = (id, r) => {
    results.push({ id, ...r });
    console.log(`N8N_CANARY CHECK ${id} ${r.pass ? "PASS" : "FAIL"} ${r.detail}`);
  };
  const launchOpts = opts.chromePath ? { executablePath: opts.chromePath } : {};
  const br = await chromium.launch(launchOpts);
  const mk = async (role) => {
    const ctxOpts = { viewport: { width: 1280, height: 800 } };
    if (opts.nologin) ctxOpts.extraHTTPHeaders = role === "NONE" ? {} : { "x-stub-role": role.toLowerCase() };
    const ctx = await br.newContext(ctxOpts);
    if (!opts.nologin && role !== "NONE") {
      const lr = await ctx.request.post(BASE + "/api/auth/login/password", {
        data: { username: creds[`QA_${role}_USER`], password: creds[`QA_${role}_PASSWORD`] },
        headers: { origin: BASE },
      });
      if (lr.status() !== 200) {
        rec(`login_${role.toLowerCase()}`, { pass: false, detail: `login status=${lr.status()}` });
        throw new Error(`login ${role} failed`);
      }
    }
    return ctx;
  };
  const tabs = async (ctx) => {
    const pg = await ctx.newPage();
    await pg.goto(BASE + "/", { waitUntil: "networkidle" });
    await pg.waitForTimeout(2500);
    const t = await pg.evaluate(() =>
      [...document.querySelectorAll("a:not(.brand),button,[role=tab]")]
        .map((e) => (e.textContent || "").trim())
        .filter((x) => /^(Noevia|Hermes|n8n)$/i.test(x))
    );
    await pg.close();
    return t;
  };
  let code = 0;
  try {
    const admin = await mk("ADMIN");
    const probe = await admin.request.get(BASE + "/app/n8n/", { maxRedirects: 0 });
    const adminTabs = await tabs(admin);
    if (probe.status() === 404) {
      const s = checkSwitcherOff(adminTabs);
      rec("f_switcher_off", s);
      console.log(`N8N_CANARY ${s.pass ? "SKIP n8n_off" : "FAIL n8n_off_but_switcher_shows_n8n"}`);
      await br.close();
      return s.pass ? 0 : 1;
    }
    const pg = await admin.newPage();
    const cons = [], resps = [], failed = [];
    pg.on("console", (m) => { if (m.type() === "error") cons.push(m.text()); });
    pg.on("pageerror", (e) => cons.push(String((e && e.message) || e)));
    pg.on("response", (r) => {
      try { resps.push({ url: r.url(), status: r.status(), ct: r.headers()["content-type"] || "" }); } catch (_) {}
    });
    pg.on("requestfailed", (r) => {
      if (new URL(r.url()).host !== baseHost) return;
      failed.push(`${r.url().split("?")[0].slice(-60)}: ${(r.failure() || {}).errorText || "failed"}`);
    });
    await pg.goto(BASE + "/app/n8n/", { waitUntil: "domcontentloaded", timeout: opts.waitMs }).catch(() => {});
    let ok = false;
    try {
      await pg.waitForFunction(() => {
        const a = document.querySelector("#app");
        return !!a && a.childElementCount > 0;
      }, null, { timeout: opts.waitMs });
      ok = true;
    } catch (_) {}
    if (ok) {
      try { await pg.waitForLoadState("networkidle", { timeout: 15000 }); } catch (_) {}
      await pg.waitForTimeout(1500);
    }
    const dom = await pg.evaluate((sel) => {
      const a = document.querySelector("#app");
      const els = [...document.querySelectorAll(sel)];
      const vis = (e) => {
        const r = e.getBoundingClientRect();
        const s = getComputedStyle(e);
        return r.width > 0 && r.height > 0 && s.visibility !== "hidden" && s.display !== "none";
      };
      return { appChildren: a ? a.childElementCount : 0, title: document.title || "", testid: els.length, visible: !!a && vis(a) && (els.length === 0 || els.some(vis)) };
    }, RENDER_SEL);
    try { await pg.screenshot({ path: opts.shot }); } catch (_) {}
    rec("a_render", checkRender(dom));
    rec("b_console", checkConsole(cons));
    rec("c_assets", checkAssets(resps, failed));
    if (failed.length) console.log(`N8N_CANARY INFO requestfailed ${failed.slice(0, 5).join(" | ")}`);
    const hz = await admin.request.get(BASE + "/app/n8n/healthz");
    let isJson = false;
    try { JSON.parse(await hz.text()); isJson = true; } catch (_) {}
    rec("d_healthz", checkHealthz(hz.status(), hz.headers()["content-type"], isJson));
    const member = await mk("MEMBER");
    const anon = await mk("NONE");
    const ms = (await member.request.get(BASE + "/app/n8n/", { maxRedirects: 0 })).status();
    const as = (await anon.request.get(BASE + "/app/n8n/", { maxRedirects: 0 })).status();
    rec("e_auth", checkAuth(ms, as));
    rec("f_switcher", checkSwitcher(adminTabs, await tabs(member)));
    const fails = results.filter((r) => !r.pass).length;
    console.log(`N8N_CANARY ${fails ? "FAIL" : "PASS"} checks=${results.length} failed=${fails} screenshot=${opts.shot}`);
    code = fails ? 1 : 0;
  } finally {
    await br.close().catch(() => {});
  }
  return code;
}
