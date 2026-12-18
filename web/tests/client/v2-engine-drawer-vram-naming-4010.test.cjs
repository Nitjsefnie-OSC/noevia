"use strict";
// #4010: Engine drawer must render per-GPU used/total VRAM from devices or stats API, keep the honest
// "Not measured" fallback when unmeasured, and unify naming ("Models") across top-right pill, More menu, and drawer title.
const test = require("node:test");
const assert = require("node:assert/strict");
const { startServer, withDom, json } = require("./v2-dom-harness.cjs");

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1024 ** 3;

function makeHandler({ statsPayload, devicesPayload }) {
  return (rel) => {
    const p = rel.split("?")[0];
    if (p === "/api/features") return { flags: { engineView: true }, features: [] };
    if (p === "/api/workspace") return { projects: [], freeChats: [] };
    if (p === "/api/stats") return statsPayload;
    if (p === "/api/engine/devices") return devicesPayload;
    if (p === "/api/models/installed") return [{ name: "synth-main", kind: "chat", labels: [], loaded: true, sizeGB: 20.5, maxContext: 65536 }];
    if (p === "/api/auto-roles") return { configured: true, roles: { fast: "synth-main", smart: "synth-main" } };
    if (p === "/api/models/routing-default") return { routing: "auto" };
    if (p === "/api/models/reasoning-settings") return { default: "default", admin: true };
    if (p === "/api/models/dir") return { path: "/models", free: 200 * GIB };
    if (p === "/api/models/machines") return { machines: [], services: [] };
    return json({}, 404);
  };
}

async function mountDrawer(d) {
  const { EngineDrawer } = await d.ssr("/src/v2/surfaces/EngineDrawer.tsx");
  const { ShellContext } = await d.ssr("/src/v2/shell/shell-context.tsx");
  const shellVal = { isMobile: false, isTablet: false, small: false, smallInspector: false, inspectorOpen: false, setInspectorOpen() {}, layout: "desktop", setLayout() {}, engineDrawerOpen: true, setEngineDrawerOpen() {}, toggleEngineDrawer() {} };
  await d.mount(d.React.createElement(ShellContext.Provider, { value: shellVal }, d.React.createElement(EngineDrawer, { open: true, onOpenChange() {} })));
  await d.settle(120);
}

test("drawer title is unified as Models and renders per-GPU used/total VRAM from /api/stats", async () => {
  const handler = makeHandler({
    statsPayload: {
      up: true, tokensPerSecond: 42.1, timeToFirstToken: 0.4, inputTokens: null, outputTokens: null,
      inputTokensTotal: null, outputTokensTotal: null, requestCount: null,
      cpuPercent: 14, gpuPercent: 68, vramGb: 20.5, vramTotalGb: 32.0, memoryGb: 12.0,
      gpus: [
        { id: "gpu0", vramUsedGb: 12.0, vramTotalGb: 16.0 },
        { id: "gpu1", vramUsedGb: 8.5, vramTotalGb: 16.0 },
      ],
    },
    devicesPayload: {
      measuredAt: new Date().toISOString(),
      machines: [{
        machineId: "engine", name: "engine", kind: "engine", source: "agent", windowMs: 500,
        devices: [
          { id: "gpu0", kind: "gpu", name: null, utilPct: 68, memUsedBytes: null, memTotalBytes: 16 * GIB },
          { id: "gpu1", kind: "gpu", name: null, utilPct: 54, memUsedBytes: null, memTotalBytes: 16 * GIB },
        ],
      }],
    },
  });
  await withDom(server, { role: "admin", hash: "#/chat", handler }, async (d) => {
    await mountDrawer(d);
    const titleEl = d.q("[data-engine-drawer] .font-semibold");
    assert.equal(titleEl.textContent.trim(), "Models", "drawer title must match Models pill and More menu");
    const vramEl = d.q("[data-metric=\"vram\"]");
    assert.match(vramEl.textContent, /20\.5\s*GiB\s*\/\s*32(\.0)?\s*GiB/, `expected used/total VRAM, got ${vramEl.textContent}`);
    const perGpuEl = d.q("[data-metric=\"vram-per-gpu\"]");
    assert.ok(perGpuEl, "per-GPU VRAM breakdown rendered");
    assert.match(perGpuEl.textContent, /GPU0.*12.*16/i);
    assert.match(perGpuEl.textContent, /GPU1.*8\.5.*16/i);
  });
});

test("drawer keeps honest Not measured fallback when VRAM used is unavailable", async () => {
  const handler = makeHandler({
    statsPayload: {
      up: true, tokensPerSecond: null, timeToFirstToken: null, inputTokens: null, outputTokens: null,
      inputTokensTotal: null, outputTokensTotal: null, requestCount: null,
      cpuPercent: 10, gpuPercent: 25, vramGb: null, memoryGb: 6.0,
    },
    devicesPayload: {
      measuredAt: new Date().toISOString(),
      machines: [{
        machineId: "engine", name: "engine", kind: "engine", source: "agent", windowMs: 500,
        devices: [
          { id: "gpu0", kind: "gpu", name: null, utilPct: 25, memUsedBytes: null, memTotalBytes: null },
        ],
      }],
    },
  });
  await withDom(server, { role: "admin", hash: "#/chat", handler }, async (d) => {
    await mountDrawer(d);
    const vramEl = d.q("[data-metric=\"vram\"]");
    assert.match(vramEl.textContent, /Not measured/i, `expected honest Not measured fallback, got ${vramEl.textContent}`);
  });
});
