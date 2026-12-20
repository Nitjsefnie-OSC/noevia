// Synthetic Playwright verification & screenshot harness for web v2 motion overhaul PR 2.
// Serves a pre-built dist directory (QA_DIST_DIR) with synthetic API responses only.
// Covers: 1440x900, 1280x720, 820x1180 (touch tablet), 390x844 (phone), 568x320 (landscape).
// Usage: node tests/workflow/animation-pr2-playwright.mjs <round-label> <out-dir>
import { createRequire } from "node:module";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { extname, join, resolve } from "node:path";

const require = createRequire(import.meta.url);
const pwPath = process.env.PLAYWRIGHT_CORE_PATH || "playwright-core";
const { chromium } = require(pwPath);

const round = process.argv[2] || "round-1";
const outDir = resolve(process.argv[3] || `../.qa-animation-pr2/${round}`);
mkdirSync(outDir, { recursive: true });

const PORT = Number(process.env.QA_PORT || 5192);
const BASE_URL = `http://127.0.0.1:${PORT}`;
const NOW = Date.UTC(2026, 11, 19, 18, 0, 0);

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".ttf": "font/ttf",
  ".json": "application/json; charset=utf-8",
};

const CHATS = [
  {
    id: "chat-synth-pr2",
    title: "Motion system PR 2 notes",
    updatedAt: NOW - 120_000,
    createdAt: NOW - 3_600_000,
    projectId: null,
    routing: "local",
    model: "local-synth-7b",
    messages: [
      {
        id: "m-u1",
        role: "user",
        content: "Check our GPU meter scaling, collapsible disclosures, and loading shimmers.",
        createdAt: NOW - 3_500_000,
      },
      {
        id: "m-a1",
        role: "assistant",
        reasoning: "Checking progress indicator scaleX, ContextMeter transform, Radix CollapsibleContent animations, and reduced-motion static fallbacks.",
        reasoningMs: 2400,
        toolCalls: [
          { name: "read_file", target: "progress.tsx", status: "done", args: "{\"path\":\"web/src/v2/components/ui/progress.tsx\"}", result: "Uses GPU transform: scaleX() with origin-left." },
          { name: "read_file", target: "ContextMeter.tsx", status: "done", args: "{\"path\":\"web/src/v2/components/ContextMeter.tsx\"}", result: "Replaced transition-width with transition-transform." },
          { name: "read_file", target: "collapsible.tsx", status: "done", args: "{\"path\":\"web/src/v2/components/ui/collapsible.tsx\"}", result: "Added nv-collapsible-content reveal." },
        ],
        content: "All PR 2 checks are ready:\n\n- Progress and ContextMeter animate **scaleX** on the compositor.\n- Collapsible disclosures sync chevron rotation at **180ms**.\n- Skeleton shimmers stop cleanly under **prefers-reduced-motion: reduce**.",
        createdAt: NOW - 3_490_000,
      },
    ],
  },
  {
    id: "chat-synth-2",
    title: "Accessibility checklist",
    updatedAt: NOW - 800_000,
    createdAt: NOW - 7_200_000,
    projectId: null,
    routing: "local",
    model: "local-synth-7b",
    messages: [
      { id: "m-2u", role: "user", content: "List reduced motion rules.", createdAt: NOW - 7_000_000 },
      { id: "m-2a", role: "assistant", content: "All motion-safe guards stop spin, pulse, and shimmer.", createdAt: NOW - 6_990_000 },
    ],
  },
];

async function startStatic(distDir) {
  const root = resolve(distDir);
  const srv = createServer((req, res) => {
    const rawPath = (req.url || "/").split("?")[0];
    let filePath = join(root, rawPath === "/" ? "ui-v2.html" : rawPath);
    if (!filePath.startsWith(root) || !existsSync(filePath) || statSync(filePath).isDirectory()) {
      filePath = join(root, "ui-v2.html");
    }
    const ext = extname(filePath);
    res.writeHead(200, { "content-type": MIME[ext] || "application/octet-stream" });
    res.end(readFileSync(filePath));
  });
  await new Promise((res) => srv.listen(PORT, "127.0.0.1", res));
  return { close: () => new Promise((res) => srv.close(res)) };
}

async function stubRoutes(page, { delayChatId = null, delayMs = 2000, withDownloads = true } = {}) {
  await page.route("**/version.json*", (r) => r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ version: "dev" }) }));
  await page.route("**/favicon.ico", (r) => r.fulfill({ status: 204 }));
  await page.route("**/api/**", async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname;
    const method = req.method().toUpperCase();
    const sendJson = (body, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

    if (p === "/api/auth/session") {
      return sendJson({
        authenticated: true,
        setupRequired: false,
        user: { id: "u_synth", username: "reviewer", displayName: "Alex Reviewer", role: "admin", diaryEnabled: false },
      });
    }
    if (p === "/api/features") return sendJson({ flags: { modelManager: true, aiPane: true, modelCatalog: true } });
    if (p === "/api/health") return sendJson({ ok: true, inferenceUp: true });
    if (p === "/api/account/preferences") {
      return sendJson({ notifications: { replyFinished: true, approvalNeeded: true }, sendKey: "enter", locale: "en-US", tools: { personal: [], off: [] } });
    }
    if (p === "/api/profile") {
      return sendJson({ id: "u_synth", username: "reviewer", displayName: "Alex Reviewer", role: "admin" });
    }
    if (p === "/api/chats" && method === "GET") {
      return sendJson({
        chats: CHATS.map((c) => ({ id: c.id, title: c.title, updatedAt: c.updatedAt, createdAt: c.createdAt, projectId: c.projectId, routing: c.routing, model: c.model })),
      });
    }
    if (p === "/api/workspace") {
      return sendJson({
        freeChats: CHATS.map((c) => ({ id: c.id, title: c.title, updatedAt: c.updatedAt, createdAt: c.createdAt, projectId: null, routing: c.routing, model: c.model })),
        projects: [{ id: "proj-synth-1", name: "Frontend Motion", updatedAt: NOW - 1000, chats: [] }],
        archivedChats: [],
      });
    }
    const ctxMatch = p.match(/^\/api\/chats\/([^/]+)\/context-window$/);
    if (ctxMatch && method === "GET") {
      return sendJson({
        meter: {
          used: 18400,
          limit: 32768,
          reserve: 4096,
          safety: 1024,
          threshold: 26214,
          parts: [
            { name: "System prompt", tokens: 3200 },
            { name: "Conversation", tokens: 12000 },
            { name: "Tool results", tokens: 3200 },
          ],
          covered: 0,
        },
      });
    }
    const chatMatch = p.match(/^\/api\/chats\/([^/]+)(?:\/(?:messages|history))?$/);
    if (chatMatch && method === "GET") {
      const id = chatMatch[1];
      if (delayChatId && id === delayChatId) {
        await new Promise((r) => setTimeout(r, delayMs));
      }
      const found = CHATS.find((c) => c.id === id);
      if (p.endsWith("/history")) {
        return sendJson({ history: found ? found.messages : [], revision: "rev-synth-1" });
      }
      if (found) return sendJson({ id: found.id, title: found.title, messages: found.messages, history: found.messages });
      return sendJson({ id, title: "New chat", messages: [], history: [] });
    }
    if (p === "/api/model-manager/downloads") {
      if (!withDownloads) return sendJson({ jobs: [] });
      return sendJson({
        jobs: [
          { id: "dl-det-1", repo: "synth-org/SynthModel-7B", filename: "synth-7b-q4.gguf", status: "downloading", pct: 62, bytes: 4_000_000_000, downloaded: 2_480_000_000, speedH: "85 MB/s", etaH: "18s" },
          { id: "dl-ind-2", repo: "synth-org/SynthVision-3B", filename: "synth-vision-3b.gguf", status: "downloading", pct: 0, bytes: null, downloaded: 310_000_000, speedH: "24 MB/s", etaH: "" },
        ],
      });
    }
    if (p.includes("tune-queue")) return sendJson({ items: [] });
    if (p === "/api/models" || p === "/api/models/installed") {
      return sendJson({
        models: [
          { id: "local-synth-7b", name: "Synth Local 7B", source: "local", provider: "local", available: true, loaded: true, contextLength: 32768 },
        ],
      });
    }
    if (p === "/api/projects") return sendJson({ projects: [{ id: "proj-synth-1", name: "Frontend Motion", updatedAt: NOW - 1000 }] });
    if (p === "/api/tasks" || p === "/api/agents" || p === "/api/missions") return sendJson({ items: [], tasks: [], agents: [] });
    if (p === "/api/providers") return sendJson({ providers: [] });
    if (p === "/api/workspaces") return sendJson({ workspaces: [] });
    return sendJson({});
  });
}

async function run() {
  const distDir = process.env.QA_DIST_DIR || resolve("dist");
  const server = await startStatic(distDir);
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.CHROMIUM_PATH || undefined,
    args: ["--no-sandbox", "--disable-dev-shm-usage"],
  });

  const metrics = { round, checks: {}, viewports: {}, errors: [] };

  try {
    // 1. Desktop 1440x900: full PR 2 inspection (ContextMeter, Progress, DownloadsTray shimmer, ToolCalls collapsible, Rail toggle)
    const dCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: "no-preference" });
    const dPage = await dCtx.newPage();
    dPage.on("pageerror", (e) => metrics.errors.push(`desktop pageerror: ${e.message}`));
    await stubRoutes(dPage, { withDownloads: true });
    await dPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-pr2`, { waitUntil: "networkidle" });
    await dPage.waitForTimeout(500);

    // Ensure DownloadsTray is open if collapsed
    const trayBtn = dPage.locator("[data-tray-toggle]");
    if (await trayBtn.count()) {
      const exp = await trayBtn.getAttribute("aria-expanded");
      if (exp !== "true") await trayBtn.click();
      await dPage.waitForTimeout(250);
    }

    await dPage.screenshot({ path: resolve(outDir, "1440-chat-tools-meters.png") });
    metrics.viewports["1440x900"] = await dPage.evaluate(() => ({
      overflowX: document.documentElement.scrollWidth > document.documentElement.clientWidth,
      scrollW: document.documentElement.scrollWidth,
      clientW: document.documentElement.clientWidth,
    }));

    // Check GPU scaleX on ContextMeter and Progress
    metrics.checks.contextMeter = await dPage.evaluate(() => {
      const meter = document.querySelector("[data-context-meter] [role=\"meter\"] > span");
      if (!meter) return null;
      const cs = getComputedStyle(meter);
      return { transform: cs.transform, transformOrigin: cs.transformOrigin, transitionProperty: cs.transitionProperty, transitionDuration: cs.transitionDuration, inlineWidth: meter.style.width, inlineTransform: meter.style.transform };
    });

    metrics.checks.progressAndDownloads = await dPage.evaluate(() => {
      const ind = document.querySelector("[data-slot=\"progress-indicator\"]");
      const indet = document.querySelector("[data-indeterminate] .nv-shimmer-bar");
      const items = [...document.querySelectorAll("[data-tray-job]")];
      return {
        progress: ind ? { transform: getComputedStyle(ind).transform, transformOrigin: getComputedStyle(ind).transformOrigin, transitionProperty: getComputedStyle(ind).transitionProperty, inlineWidth: ind.style.width, inlineTransform: ind.style.transform } : null,
        indeterminate: indet ? { animationName: getComputedStyle(indet).animationName, animationDuration: getComputedStyle(indet).animationDuration } : null,
        trayItemCount: items.length,
        trayItemsHaveNvList: items.every((el) => el.classList.contains("nv-list-item")),
      };
    });

    // Check ToolCalls stagger
    metrics.checks.toolCalls = await dPage.evaluate(() => {
      const rows = [...document.querySelectorAll("ul[aria-label] li.nv-list-item")];
      return rows.map((el) => ({
        text: (el.textContent || "").trim().slice(0, 32),
        stagger: el.style.getPropertyValue("--nv-stagger") || "0",
        animationName: getComputedStyle(el).animationName,
        animationDelay: getComputedStyle(el).animationDelay,
      }));
    });

    // Open ThinkingPanel & first ToolCall collapsible and capture mid-frame + open
    const thinkTrigger = dPage.locator("button.group\\/think").first();
    if (await thinkTrigger.count()) {
      await thinkTrigger.click();
      await dPage.waitForTimeout(45);
      await dPage.screenshot({ path: resolve(outDir, "1440-thinking-mid.png"), animations: "allow" });
      await dPage.waitForTimeout(240);
    }
    const toolTrigger = dPage.locator("button.group\\/tool").first();
    if (await toolTrigger.count()) {
      await toolTrigger.click();
      await dPage.waitForTimeout(45);
      await dPage.screenshot({ path: resolve(outDir, "1440-collapsible-mid.png"), animations: "allow" });
      metrics.checks.collapsibleMid = await dPage.evaluate(() => {
        const el = document.querySelector("[data-slot=\"collapsible-content\"][data-state=\"open\"]");
        if (!el) return null;
        const cs = getComputedStyle(el);
        return { animationName: cs.animationName, animationDuration: cs.animationDuration, opacity: cs.opacity, transform: cs.transform };
      });
      await dPage.waitForTimeout(260);
      await dPage.screenshot({ path: resolve(outDir, "1440-collapsible-open.png") });
    }

    // Toggle desktop Rail collapse/expand and verify no width transition + nv-rail-settle
    const collapseBtn = dPage.locator("nav[data-rail-mode] .side-head button.icon-btn").first();
    if (await collapseBtn.count()) {
      await collapseBtn.click();
      await dPage.waitForTimeout(40);
      metrics.checks.railCollapsed = await dPage.evaluate(() => {
        const nav = document.querySelector("nav[data-rail-mode]");
        const head = nav?.querySelector(".side-head");
        if (!nav) return null;
        const ncs = getComputedStyle(nav);
        const hcs = head ? getComputedStyle(head) : null;
        return {
          transitionProperty: ncs.transitionProperty,
          railCollapsed: nav.getAttribute("data-rail-collapsed"),
          railToggled: nav.getAttribute("data-rail-toggled"),
          headAnimName: hcs?.animationName,
        };
      });
      await dPage.waitForTimeout(200);
      await dPage.screenshot({ path: resolve(outDir, "1440-rail-collapsed.png") });
      await collapseBtn.click();
      await dPage.waitForTimeout(200);
    }
    await dCtx.close();

    // 2. Chat loading shimmer screenshot (normal + reduced motion)
    const lCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: "no-preference" });
    const lPage = await lCtx.newPage();
    await stubRoutes(lPage, { delayChatId: "chat-synth-pr2", delayMs: 2500, withDownloads: false });
    await lPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-pr2`, { waitUntil: "domcontentloaded" });
    await lPage.waitForSelector("[data-chat-loading]", { timeout: 8000 });
    await lPage.waitForTimeout(180);
    await lPage.screenshot({ path: resolve(outDir, "1440-chat-loading-shimmer.png"), animations: "allow" });
    metrics.checks.shimmer = await lPage.evaluate(() => {
      const bar = document.querySelector("[data-chat-loading] .nv-shimmer");
      if (!bar) return null;
      const cs = getComputedStyle(bar);
      return { animationName: cs.animationName, animationDuration: cs.animationDuration, opacity: cs.opacity };
    });
    await lCtx.close();

    const rCtx = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" });
    const rPage = await rCtx.newPage();
    await stubRoutes(rPage, { delayChatId: "chat-synth-pr2", delayMs: 2500, withDownloads: true });
    await rPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-pr2`, { waitUntil: "domcontentloaded" });
    await rPage.waitForSelector("[data-chat-loading]", { timeout: 8000 });
    const rTrayBtn = rPage.locator("[data-tray-toggle]");
    if (await rTrayBtn.count()) {
      const exp = await rTrayBtn.getAttribute("aria-expanded");
      if (exp !== "true") await rTrayBtn.click();
    }
    await rPage.waitForTimeout(180);
    await rPage.screenshot({ path: resolve(outDir, "1440-reduced-motion-loading.png") });
    metrics.checks.reducedMotionLoading = await rPage.evaluate(() => {
      const bar = document.querySelector("[data-chat-loading] .nv-shimmer");
      const indet = document.querySelector("[data-indeterminate] .nv-shimmer-bar");
      const spinning = [...document.querySelectorAll(".animate-spin, .animate-pulse")].filter((el) => getComputedStyle(el).animationName !== "none").length;
      return {
        shimmerAnim: bar ? getComputedStyle(bar).animationName : null,
        shimmerOpacity: bar ? getComputedStyle(bar).opacity : null,
        indetAnim: indet ? getComputedStyle(indet).animationName : null,
        indetOpacity: indet ? getComputedStyle(indet).opacity : null,
        activeSpinOrPulse: spinning,
      };
    });
    await rCtx.close();

    // 3. Remaining 4 viewports: 1280x720, 820x1180 (touch tablet), 390x844 (phone), 568x320 (landscape)
    const extraViews = [
      { name: "1280x720", width: 1280, height: 720, hasTouch: false, file: "1280-chat.png" },
      { name: "820x1180", width: 820, height: 1180, hasTouch: true, file: "820-tablet-chat.png" },
      { name: "390x844", width: 390, height: 844, hasTouch: true, file: "390-phone-chat.png" },
      { name: "568x320", width: 568, height: 320, hasTouch: true, file: "568-landscape-chat.png" },
    ];
    for (const v of extraViews) {
      const vCtx = await browser.newContext({ viewport: { width: v.width, height: v.height }, hasTouch: v.hasTouch, reducedMotion: "no-preference" });
      const vPage = await vCtx.newPage();
      vPage.on("pageerror", (e) => metrics.errors.push(`${v.name} pageerror: ${e.message}`));
      await stubRoutes(vPage, { withDownloads: false });
      await vPage.goto(`${BASE_URL}/ui-v2.html#/chat/chat-synth-pr2`, { waitUntil: "networkidle" });
      await vPage.waitForTimeout(450);
      await vPage.screenshot({ path: resolve(outDir, v.file) });
      metrics.viewports[v.name] = await vPage.evaluate(() => ({
        overflowX: document.documentElement.scrollWidth > document.documentElement.clientWidth,
        scrollW: document.documentElement.scrollWidth,
        clientW: document.documentElement.clientWidth,
      }));
      await vCtx.close();
    }

    writeFileSync(resolve(outDir, "metrics.json"), JSON.stringify(metrics, null, 2));
    console.log(JSON.stringify(metrics, null, 2));
  } finally {
    await browser.close();
    await server.close();
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
