// L47: the Models page reads top to bottom as jobs, this server's models, subscriptions, API keys, other machines, then tuning.
// At 1440 and 390: that order, each jump button brings its part into view, nothing is wider than the screen, and a subscription row
// opens Settings > Accounts & AI. Synthetic stub data only. Usage: npm run build && node qa/v2-models-page-l47.cjs
"use strict";
const path = require("node:path"), fs = require("node:fs"), { spawn } = require("node:child_process");
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, ".."), DIST = process.env.QA_DIST || path.join(ROOT, "dist"), SHOTS = process.env.QA_SHOTS || "";
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const ORDER = ["roles", "models", "subscriptions", "keys", "machines", "advanced"];
let failed = 0;
const check = (ok, label) => { console.log(`${ok ? "PASS" : "FAIL"}: ${label}`); if (!ok) failed++; };

(async () => {
  const port = takePort();
  const env = { ...process.env, QA_DIST: DIST, QA_AI_PANE: "1", QA_CLI_RUNNER: "1", QA_ROLES: "1" };
  const server = spawn(process.execPath, [path.join(__dirname, "v2-stub-server.cjs"), String(port)], { env, stdio: ["ignore", "ignore", "inherit"] });
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch {} await new Promise((r) => setTimeout(r, 100)); }
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
  try {
    for (const [tag, opts] of [["1440", { viewport: { width: 1440, height: 900 } }], ["390", { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }]]) {
      const ctx = await browser.newContext({ ...opts, colorScheme: "dark" });
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: "qa-v2", password: "qa-v2-password" } });
      const p = await ctx.newPage();
      const errors = []; p.on("pageerror", (e) => errors.push(e.message));
      await p.goto(`${base}/ui-v2.html#/engine`);
      await p.locator('section[aria-labelledby="v2-conn-who"] tbody tr').first().waitFor({ timeout: 15000 });
      await p.locator("[data-subscription]").first().waitFor({ timeout: 15000 });
      const tops = await p.evaluate((ids) => ids.map((id) => document.querySelector(`[data-engine-section="${id}"]`)?.getBoundingClientRect().top ?? null), ORDER);
      check(tops.every((v, i) => v !== null && (i === 0 || v > tops[i - 1])), `${tag}: parts in order ${ORDER.join(" > ")} (${tops.map((v) => v && Math.round(v)).join(",")})`);
      const wide = await p.evaluate(() => [...document.querySelectorAll("[data-engine-unified] *")].filter((el) => !el.closest("[data-engine-jump]") && el.getBoundingClientRect().right > window.innerWidth + 1).length);
      check(wide === 0, `${tag}: nothing wider than the screen (${wide})`);
      check((await p.locator("[data-subscription]").count()) === 3, `${tag}: three subscriptions listed`);
      check((await p.locator("[data-engine-ai-tab]").count()) === 0, `${tag}: provider details start closed`);
      if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `models-${tag}.png`) });
      for (const id of ["keys", "machines", "subscriptions", "models", "roles"]) {
        await p.locator(`[data-jump="${id}"]`).click();
        await p.waitForTimeout(900);
        const top = await p.evaluate((s) => document.querySelector(`[data-engine-section="${s}"]`).getBoundingClientRect().top, id);
        const nav = await p.evaluate(() => document.querySelector("[data-engine-jump]").getBoundingClientRect().bottom);
        check(top >= nav - 24 && top < opts.viewport.height * 0.75, `${tag}: jump ${id} shows that part below the bar (top ${Math.round(top)}, bar ${Math.round(nav)})`);
        if (SHOTS && id === "subscriptions") await p.screenshot({ path: path.join(SHOTS, `models-subs-${tag}.png`) });
      }
      if (SHOTS) { await p.setViewportSize({ width: opts.viewport.width, height: 2400 }); await p.waitForTimeout(500); await p.screenshot({ path: path.join(SHOTS, `models-tall-${tag}.png`) }); await p.setViewportSize(opts.viewport); }
      await p.locator("[data-subscription-open]").first().click();
      await p.waitForTimeout(600);
      const signIns = opts.viewport.width < 768 ? "#/settings/accounts-ai" : "#/settings/providers";
      check(p.url().includes(signIns), `${tag}: a subscription opens the sign-ins (${p.url().split("#")[1]})`);
      check(errors.length === 0, `${tag}: no page errors ${errors.join(" | ")}`);
      await ctx.close();
    }
  } catch (e) { check(false, e.message.split("\n")[0]); }
  finally { await browser.close(); server.kill(); }
  console.log(failed ? `RESULT: FAIL (${failed})` : "RESULT: PASS");
  process.exit(failed ? 1 : 0);
})();
