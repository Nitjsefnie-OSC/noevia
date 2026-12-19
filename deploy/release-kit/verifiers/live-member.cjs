#!/usr/bin/env node
// Read-only live evidence as the QA member: feature flags, switched-off routes, screenshots.
// Never prints secrets or cookies.
"use strict";
const fs = require("fs");

function usage() {
  console.log([
    "Usage: live-member.cjs --shots-dir DIR --base-url URL --accounts-env PATH [options]",
    "",
    "Options / env:",
    "  --shots-dir DIR        Directory for 1440px and 390px screenshots (or NOEVIA_SHOTS_DIR)",
    "  --base-url URL         Public app base URL (or NOEVIA_BASE_URL)",
    "  --accounts-env PATH    Path to synthetic QA accounts env file (or NOEVIA_QA_ACCOUNTS_ENV)",
    "  --playwright-path PATH Optional path to playwright-core module (or PLAYWRIGHT_CORE_PATH)",
    "  --chrome-path PATH     Optional Chromium executable path (or CHROME_EXECUTABLE_PATH)",
    "  -h, --help             Show this help and exit",
  ].join("\n"));
}

function parseArgs(argv) {
  const opts = {
    shotsDir: process.env.NOEVIA_SHOTS_DIR || "",
    baseUrl: process.env.NOEVIA_BASE_URL || "",
    accountsEnv: process.env.NOEVIA_QA_ACCOUNTS_ENV || "",
    playwrightPath: process.env.PLAYWRIGHT_CORE_PATH || "playwright-core",
    chromePath: process.env.CHROME_EXECUTABLE_PATH || "",
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") return { help: true };
    if (a === "--shots-dir") opts.shotsDir = argv[++i] || "";
    else if (a === "--base-url") opts.baseUrl = argv[++i] || "";
    else if (a === "--accounts-env") opts.accountsEnv = argv[++i] || "";
    else if (a === "--playwright-path") opts.playwrightPath = argv[++i] || "";
    else if (a === "--chrome-path") opts.chromePath = argv[++i] || "";
    else if (!a.startsWith("-") && !opts.shotsDir) opts.shotsDir = a;
    else throw new Error("unknown argument: " + a);
  }
  const missing = [];
  if (!opts.shotsDir) missing.push("--shots-dir / NOEVIA_SHOTS_DIR");
  if (!opts.baseUrl) missing.push("--base-url / NOEVIA_BASE_URL");
  if (!opts.accountsEnv) missing.push("--accounts-env / NOEVIA_QA_ACCOUNTS_ENV");
  if (missing.length) throw new Error("missing required argument(s): " + missing.join(", "));
  opts.baseUrl = opts.baseUrl.replace(/\/+$/, "");
  return opts;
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

  const { chromium } = require(opts.playwrightPath);
  const env = Object.fromEntries(
    fs.readFileSync(opts.accountsEnv, "utf8")
      .split("\n")
      .filter((l) => l.includes("=") && !l.trimStart().startsWith("#"))
      .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)])
  );
  const B = opts.baseUrl;
  const shots = opts.shotsDir;
  let bad = 0;
  const check = (ok, msg) => {
    if (!ok) bad++;
    console.log((ok ? "PASS: " : "FAIL: ") + msg);
  };

  (async () => {
    fs.mkdirSync(shots, { recursive: true });
    const launchOpts = {
      headless: true,
      args: ["--no-sandbox", "--disable-dev-shm-usage", "--disable-gpu"],
    };
    if (opts.chromePath) launchOpts.executablePath = opts.chromePath;
    const browser = await chromium.launch(launchOpts);
    const errors = [];
    for (const [size, ctxOpts] of [
      ["1440", { viewport: { width: 1440, height: 900 } }],
      ["390", { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }],
    ]) {
      const ctx = await browser.newContext(ctxOpts);
      const login = await ctx.request.post(B + "/api/auth/login/password", {
        headers: { origin: B },
        data: { username: env.QA_MEMBER_USER, password: env.QA_MEMBER_PASSWORD },
      });
      check(login.status() === 200, size + " member sign-in status=" + login.status());
      const flags = (await (await ctx.request.get(B + "/api/features")).json()).flags || {};
      check(
        flags.cliSignIn === true && !flags.nativeWorkflows && !flags.localSearch && !("agentMissions" in flags),
        size + " member /api/features cliSignIn=" + flags.cliSignIn + " nativeWorkflows=" + flags.nativeWorkflows + " localSearch=" + flags.localSearch + " agentMissions=" + flags.agentMissions
      );
      // Missions hides itself from members (404). Workflows refuses any non-administrator (403) before reading the switch.
      for (const [p, want] of [["/api/missions", 404], ["/api/flows", 403]]) {
        const st = (await ctx.request.get(B + p)).status();
        check(st === want, size + " member GET " + p + " = " + st);
      }
      const page = await ctx.newPage();
      page.on("pageerror", (e) => errors.push(size + ": " + String(e)));
      for (const [name, hash, sel] of [
        ["home", "#/", "textarea"],
        ["accounts-ai", "#/settings/accounts-ai", "[data-accounts-ai-pane]"],
      ]) {
        await page.goto("about:blank");
        await page.goto(B + "/" + hash, { waitUntil: "domcontentloaded" });
        let seen = true;
        await page.locator(sel).first().waitFor({ state: "visible", timeout: 30000 }).catch(() => { seen = false; });
        await page.waitForTimeout(2000);
        check(seen, size + " " + name + " renders");
        await page.screenshot({ path: `${shots}/live-member-${name}-${size}.png` });
      }
      await ctx.close();
    }
    check(errors.length === 0, "0 page errors " + JSON.stringify(errors));
    await browser.close();
    console.log(bad ? "LIVE_MEMBER_FAIL " + bad : "LIVE_MEMBER_PASS");
    process.exit(bad ? 1 : 0);
  })().catch((e) => {
    console.log("ERR " + String(e.message).split("\n")[0]);
    process.exit(2);
  });
}

module.exports = { parseArgs };
