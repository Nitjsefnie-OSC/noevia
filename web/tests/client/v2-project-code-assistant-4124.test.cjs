"use strict";
// #4124: Project Code tab must show the real Coding assistant picker when harnesses are available
// (including when only 1 harness such as pi is present), and when none is configured must show a
// clear one-line reason + setup link and keep Start task disabled even after typing a prompt.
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
    assert.equal(startBtn.disabled, true, "disabled before prompt is typed");

    const promptBox = d.q("textarea[aria-label=\"What the task should do\"]");
    await d.setValue(promptBox, "Add a health check test");
    await d.settle(40);
    assert.equal(startBtn.disabled, false, "Start task enabled once prompt is typed with a harness available");
  });
});

test("renders clear reason + setup link and keeps Start task disabled when no harnesses are configured", async () => {
  await withDom(server, { role: "admin", hash: "#/projects/proj-1/code", handler: () => json({}, 404) }, async (d) => {
    const initial = { ...BASE_STATE, harnesses: [] };
    await mountCodeTab(d, initial);

    assert.equal(d.q("select[aria-label=\"Coding assistant\"]"), null, "no picker when 0 harnesses");
    const note = d.q("[data-code-no-harness] [role=\"status\"]");
    assert.ok(note, "status reason rendered when 0 harnesses");
    assert.match(note.textContent, /None set up on this server/i);
    const setupLink = note.querySelector("a[href=\"#/settings/agent\"]");
    assert.ok(setupLink, "setup link points to #/settings/agent");

    const promptBox = d.q("textarea[aria-label=\"What the task should do\"]");
    await d.setValue(promptBox, "Add a health check test");
    await d.settle(40);

    const startBtn = [...d.w.document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Start task");
    assert.ok(startBtn, "Start task button present");
    assert.equal(startBtn.disabled, true, "Start task MUST stay disabled when no coding harness is configured");
  });
});
