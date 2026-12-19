"use strict";
// #4124: Project Code tab must show the real Coding assistant picker when harnesses are available
// (including when only 1 harness such as pi is present), and when none is configured must show a
// clear one-line reason + setup link to #/settings/agent-providers via openSettingsPage and keep
// Start task disabled with aria-describedby and no POST to /api/projects/.../code.
const test = require("node:test");
const assert = require("node:assert/strict");
const { startServer, withDom, json } = require("./v2-dom-harness.cjs");

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: "proj-1", name: "QA HomeLab", createdAt: 1700000000000 };
const BASE_STATE = {
  repositories: [{ id: "qa-web" }],
  capabilities: ["read_repository", "edit_file"],
  defaultCapabilities: ["read_repository", "edit_file"],
  sandboxed: true,
  network: false,
  networkState: "disabled",
  promptPreparation: [
    { id: "direct", label: "Direct", reason: "Sends prompt directly", offered: true },
  ],
  tasks: [],
};

async function mountCodeTab(d, initial) {
  const { CodeTab } = await d.ssr("/src/v2/surfaces/ProjectCode.tsx");
  await d.mount(d.React.createElement(CodeTab, { project: PROJECT, initial, canAct: true }));
  await d.settle(60);
}

test("renders Coding assistant <select> picker when 1 or more harnesses are available and enables Start task on prompt", async () => {
  await withDom(server, { role: "admin", hash: "#/projects/proj-1/code", handler: () => json({}, 404) }, async (d) => {
    const initial = { ...BASE_STATE, harnesses: [{ id: "pi", label: "pi", version: "0.87.0" }] };
    await mountCodeTab(d, initial);

    const picker = d.q("select[aria-label=\"Coding assistant\"]");
    assert.ok(picker, "expected Coding assistant <select> even when only 1 harness (pi) is configured");
    assert.equal(picker.options.length, 1);
    assert.equal(picker.value, "pi");
    assert.equal(d.q("[data-code-no-harness]"), null);

    const startBtn = [...d.w.document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Start task");
    assert.ok(startBtn, "Start task button present");
    assert.equal(startBtn.getAttribute("aria-describedby"), null, "aria-describedby absent when harness exists");
    assert.equal(startBtn.disabled, true, "disabled before prompt is typed");

    const promptBox = d.q("textarea[aria-label=\"What the task should do\"]");
    await d.setValue(promptBox, "Add a health check test");
    await d.settle(40);
    assert.equal(startBtn.disabled, false, "Start task enabled once prompt is typed with a harness available");
  });
});

test("when no harnesses are configured: shows reason, links via openSettingsPage to #/settings/agent-providers, sets aria-describedby, and never POSTs", async () => {
  let postCount = 0;
  await withDom(server, {
    role: "admin",
    hash: "#/projects/proj-1/code",
    handler: (url, method) => {
      if (url.includes("/api/projects/proj-1/code") && method === "POST") {
        postCount += 1;
        return json({ ok: true });
      }
      return json({}, 404);
    },
  }, async (d) => {
    const { closeSettingsPage } = await d.ssr("/src/v2/shell/settings-nav.ts");
    const { cameFromApp } = await d.ssr("/src/v2/shell/came-from-app.ts");
    const initial = { ...BASE_STATE, harnesses: [] };
    await mountCodeTab(d, initial);

    assert.equal(d.q("select[aria-label=\"Coding assistant\"]"), null, "no picker when 0 harnesses");
    const note = d.q("#code-no-harness-note");
    assert.ok(note, "status reason with id code-no-harness-note rendered when 0 harnesses");
    assert.match(note.textContent, /None set up on this server/i);
    assert.match(note.textContent, /Settings → Providers/);
    const setupLink = note.querySelector("a[href=\"#/settings/agent-providers\"]");
    assert.ok(setupLink, "setup link points to #/settings/agent-providers");

    const promptBox = d.q("textarea[aria-label=\"What the task should do\"]");
    await d.setValue(promptBox, "Add a health check test");
    await d.settle(40);

    const startBtn = [...d.w.document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Start task");
    assert.ok(startBtn, "Start task button present");
    assert.equal(startBtn.getAttribute("aria-describedby"), "code-no-harness-note", "Start task references no-harness note");
    assert.equal(startBtn.disabled, true, "Start task MUST stay disabled when no coding harness is configured");

    // Attempt clicking disabled Start task -> must not POST
    await d.click(startBtn);
    await d.settle(40);
    assert.equal(postCount, 0, "must never POST /api/projects/.../code when no harness is configured");

    // Clicking setup link opens Settings via openSettingsPage (records cameFromApp so Close/Escape returns to Code tab)
    let backCalled = 0;
    const origBack = d.w.history.back.bind(d.w.history);
    d.w.history.back = () => { backCalled += 1; d.w.location.hash = "#/projects/proj-1/code"; };
    try {
      await d.click(setupLink);
      await d.settle(40);
      assert.equal(d.w.location.hash, "#/settings/agent-providers", "navigated to #/settings/agent-providers");
      assert.equal(cameFromApp.current, true, "openSettingsPage marked cameFromApp so Close/Escape returns here");
      closeSettingsPage();
      assert.equal(backCalled, 1, "closeSettingsPage returned via history.back()");
      assert.equal(d.w.location.hash, "#/projects/proj-1/code", "returned to the project Code tab");
    } finally {
      d.w.history.back = origBack;
    }
  });
});

test("recovers from stale harness selection when harnesses change (0->1 and selected harness removed)", async () => {
  let serverHarnesses = [{ id: "pi", label: "pi", version: "0.87.0" }];
  const postedBodies = [];
  await withDom(server, {
    role: "admin",
    hash: "#/projects/proj-1/code",
    handler: (url, method, body) => {
      if (url.includes("/api/projects/proj-1/code") && method === "GET") {
        return json({ ...BASE_STATE, harnesses: serverHarnesses });
      }
      if (url.includes("/api/projects/proj-1/code") && method === "POST") {
        postedBodies.push(body);
        return json({ task: { id: "t-1", status: "queued" } });
      }
      return json({}, 404);
    },
  }, async (d) => {
    // Case 1: 0 -> 1 harness after Refresh
    await mountCodeTab(d, { ...BASE_STATE, harnesses: [] });
    assert.equal(d.q("select[aria-label=\"Coding assistant\"]"), null);

    const refreshBtn = () => [...d.w.document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Refresh");
    assert.ok(refreshBtn(), "Refresh button present");
    await d.click(refreshBtn());
    await d.settle(60);

    const picker = d.q("select[aria-label=\"Coding assistant\"]");
    assert.ok(picker, "picker appears when harnesses go 0 -> 1");
    assert.equal(picker.value, "pi", "active harness automatically selects first available harness");

    // Case 2: 2 harnesses -> user picks second -> refresh removes second -> falls back to first
    serverHarnesses = [
      { id: "pi", label: "pi", version: "0.87.0" },
      { id: "codex", label: "Codex", version: "1.0.0" },
    ];
    await d.click(refreshBtn());
    await d.settle(60);
    const sel = d.q("select[aria-label=\"Coding assistant\"]");
    await d.act(() => { sel.value = "codex"; sel.dispatchEvent(new d.w.Event("change", { bubbles: true })); });
    await d.settle(30);
    assert.equal(d.q("select[aria-label=\"Coding assistant\"]").value, "codex");

    serverHarnesses = [{ id: "pi", label: "pi", version: "0.87.0" }];
    await d.click(refreshBtn());
    await d.settle(60);
    assert.equal(d.q("select[aria-label=\"Coding assistant\"]").value, "pi", "stale selection falls back to remaining harness");

    // Submit task -> payload uses the live fallback harness ("pi"), never the removed one ("codex")
    await d.setValue(d.q("textarea[aria-label=\"What the task should do\"]"), "Check health");
    await d.settle(30);
    const startBtn = [...d.w.document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Start task");
    assert.equal(startBtn.disabled, false);
    await d.click(startBtn);
    await d.settle(60);
    assert.equal(postedBodies.length, 1);
    assert.equal(postedBodies[0].harness, "pi");
  });
});
