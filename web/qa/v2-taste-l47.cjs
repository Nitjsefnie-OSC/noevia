// L47 taste pass, browser checks a jsdom test cannot make: on a phone the Diary's month row never overlaps or leaves the column in any
// language; a small multi-line field raised to 16px has room between its lines while the page editor keeps its own; the mark wakes once.
// Synthetic stub data only. Needs PLAYWRIGHT_MODULE and a built dist/.
"use strict";
const path = require("node:path"), fs = require("node:fs"), { spawn } = require("node:child_process");
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, ".."), DIST = process.env.QA_DIST || path.join(ROOT, "dist"), SHOTS = process.env.QA_SHOTS || "";
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");

const CASES = [[390, "en-GB"], [390, "fr-FR"], [390, "nl-NL"], [360, "en-GB"], [360, "fr-FR"], [320, "en-GB"], [320, "fr-FR"], [320, "nl-NL"], [320, "it-IT"], [320, "nb-NO"], [320, "sv-SE"], [320, "es-ES"], [320, "de-DE"]];

(async () => {
  const port = takePort();
  const server = spawn(process.execPath, [path.join(__dirname, "v2-stub-server.cjs"), String(port)], { env: { ...process.env, QA_DIST: DIST }, stdio: ["ignore", "ignore", "inherit"] });
  const base = `http://127.0.0.1:${port}`;
  let failed = 0;
  const check = (ok, what) => { console.log(`${ok ? "PASS" : "FAIL"}: ${what}`); if (!ok) failed += 1; };
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch {} await new Promise((r) => setTimeout(r, 100)); }
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
  const phone = async (width, locale) => {
    const ctx = await browser.newContext({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true, colorScheme: "dark", locale });
    await ctx.request.post(`${base}/api/auth/login/password`, { data: { username: "qa-v2", password: "qa-v2-password" } });
    return ctx;
  };
  // Boxes of the month row, against the column it sits in.
  const month = (p) => p.evaluate(() => {
    const column = document.querySelector(".journal-main").getBoundingClientRect();
    return { left: column.left, right: column.right, items: [...document.querySelectorAll(".journal-main > .journal-toolbar > *")].map((e) => { const r = e.getBoundingClientRect(); return { x: r.left, y: r.top, r: r.right, b: r.bottom, w: Math.round(r.width), h: Math.round(r.height), spill: e.scrollWidth - e.clientWidth }; }) };
  });
  try {
    for (const [width, locale] of CASES) {
      const ctx = await phone(width, locale);
      const p = await ctx.newPage();
      await p.goto(`${base}/ui-v2.html#/diary`);
      await p.locator(".journal-month-button").waitFor({ state: "visible", timeout: 8000 });
      const year = new Date().getFullYear() - 1;
      for (const which of ["now", "september"]) {
        if (which === "september") {
          await p.locator(".journal-heading").click();
          await p.locator(".journal-picker .journal-toolbar button").first().click();
          await p.locator(".journal-months button").nth(8).click();
          await p.waitForTimeout(500);
        }
        const { left, right, items } = await month(p);
        const tag = `${width} ${locale} ${which === "now" ? "this month" : `September ${year}`}`;
        const hits = [];
        items.forEach((a, i) => items.slice(i + 1).forEach((c, j) => { if (a.x < c.r - 0.5 && c.x < a.r - 0.5 && a.y < c.b - 0.5 && c.y < a.b - 0.5) hits.push(`${i}+${i + 1 + j}`); }));
        check(items.length === 5 && !hits.length, `${tag}: nothing in the month row overlaps (${hits.join(", ") || "none"})`);
        check(items.every((i) => i.spill <= 1), `${tag}: no control's words spill out of it (${items.map((i) => i.spill).join(", ")})`);
        check(items.every((i) => i.h >= 44 && i.x >= left - 0.5 && i.r <= right + 0.5), `${tag}: 44px tall and inside the column (${items.map((i) => `${i.w}x${i.h}`).join(" ")})`);
        const rows = [...new Set(items.map((i) => Math.round((i.y + i.b) / 2)))].length;
        check(rows === (width >= 390 ? 1 : 2), `${tag}: ${width >= 390 ? "one row" : "month on one row, Today and this month under it"} (${rows})`);
        check(items.length === 5 && items[4].x - items[3].r >= 4, `${tag}: Today and this month do not touch`);
        if (SHOTS) await p.screenshot({ path: path.join(SHOTS, `taste-month-${width}-${locale}-${which}.png`) });
      }
      await ctx.close();
    }

    const ctx = await phone(390, "en-GB");
    const p = await ctx.newPage();
    const type = (loc) => loc.evaluate((e) => { const s = getComputedStyle(e); return { size: parseFloat(s.fontSize), line: parseFloat(s.lineHeight) }; });
    await p.goto(`${base}/ui-v2.html#/make`);
    const body = p.locator("[data-make-page-body]");
    await body.waitFor({ state: "visible", timeout: 8000 });
    const notes = await type(body);
    check(notes.size >= 16 && notes.line >= notes.size * 1.3, `390: the notes field reads comfortably (${notes.size}px on a ${notes.line}px line)`);
    await p.goto(`${base}/ui-v2.html#/spaces/sp-notes/pg-sync`);
    const editor = p.locator("textarea").first();
    await editor.waitFor({ state: "visible", timeout: 8000 });
    const prose = await type(editor);
    check(prose.line === 28, `390: the page editor keeps its own 28px line (${prose.line}px)`);

    const waking = () => p.evaluate(() => document.querySelector(".chat-home .greet")?.hasAttribute("data-wake"));
    await p.goto("about:blank");
    await p.goto(`${base}/ui-v2.html#/chat`);
    await p.locator(".chat-home .greet").waitFor({ timeout: 8000 });
    await p.waitForTimeout(1500);
    check(await waking() === false, "390: the mark has finished waking");
    await p.evaluate(() => { location.hash = "#/projects"; });
    await p.waitForTimeout(600);
    await p.evaluate(() => { location.hash = "#/chat"; });
    await p.locator(".chat-home .greet").waitFor({ timeout: 8000 });
    check(await waking() === false, "390: it does not wake again on the next new chat");
    await ctx.close();
  } finally { await browser.close(); server.kill(); }
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.log(`FAIL: ${e.message}`); process.exit(1); });
