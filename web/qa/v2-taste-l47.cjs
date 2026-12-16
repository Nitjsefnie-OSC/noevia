// L47 taste pass, browser checks a jsdom test cannot make: on a phone the Diary's month row stays on one line, and a multi-line field
// whose type is raised to 16px has a line tall enough for it. Synthetic stub data only. Needs PLAYWRIGHT_MODULE and a built dist/.
"use strict";
const path = require("node:path"), { spawn } = require("node:child_process");
const ROOT = path.join(__dirname, ".."), DIST = process.env.QA_DIST || path.join(ROOT, "dist");
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");

(async () => {
  const port = 31991;
  const server = spawn(process.execPath, [path.join(__dirname, "v2-stub-server.cjs"), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: ["ignore", "ignore", "inherit"] });
  const base = `http://127.0.0.1:${port}`;
  let failed = 0;
  const check = (ok, what) => { console.log(`${ok ? "PASS" : "FAIL"}: ${what}`); if (!ok) failed += 1; };
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch {} await new Promise((r) => setTimeout(r, 100)); }
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (const width of [390, 360, 320]) {
      const ctx = await browser.newContext({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true, colorScheme: "dark" });
      await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: "qa-v2", password: "qa-v2-password" } });
      const p = await ctx.newPage();
      await p.goto(`${base}/ui-v2.html#/diary`);
      await p.locator(".journal-month-button").waitFor({ state: "visible", timeout: 8000 });
      // Today's month, then back to the longest month name of the year before, which is the one that would wrap.
      const year = new Date().getFullYear() - 1;
      for (const month of ["this month", `September ${year}`]) {
        if (month !== "this month") {
          await p.locator(".journal-heading").click();
          await p.locator(".journal-picker .journal-toolbar button").first().click();
          await p.locator(".journal-months button").nth(8).click();
          await p.waitForTimeout(500);
        }
        const row = await p.locator(".journal-main > .journal-toolbar > *").evaluateAll((els) => els.map((e) => { const r = e.getBoundingClientRect(); return { mid: Math.round(r.top + r.height / 2), w: Math.round(r.width), h: Math.round(r.height), left: Math.round(r.left), right: Math.round(r.right) }; }));
        check(row.length === 5 && row.every((r) => Math.abs(r.mid - row[0].mid) <= 2), `${width} ${month}: the month row is one line (${row.map((r) => r.mid).join(", ")})`);
        check(row.every((r) => r.h >= 44 && r.left >= 0 && r.right <= width), `${width} ${month}: every control is 44px tall and on screen (${row.map((r) => `${r.w}x${r.h}`).join(" ")})`);
        check(row.length === 5 && row[4].left - row[3].right >= 4, `${width} ${month}: Today and this month do not touch (${row.length === 5 ? row[4].left - row[3].right : "?"}px)`);
        if (process.env.QA_SHOTS) await p.screenshot({ path: path.join(process.env.QA_SHOTS, `taste-month-${width}-${month === "this month" ? "now" : "september"}.png`) });
      }
      await p.goto(`${base}/ui-v2.html#/make`);
      const body = p.locator("[data-make-page-body]");
      await body.waitFor({ state: "visible", timeout: 8000 });
      const type = await body.evaluate((e) => { const s = getComputedStyle(e); return { size: parseFloat(s.fontSize), line: parseFloat(s.lineHeight) }; });
      check(type.size >= 16 && type.line >= type.size * 1.3, `${width}: the notes field reads comfortably (${type.size}px on a ${type.line}px line)`);
      await ctx.close();
    }
  } finally { await browser.close(); server.kill(); }
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.log(`FAIL: ${e.message}`); process.exit(1); });
