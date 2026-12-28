"use strict";
// Regression tests for sbstndalton/noevia#4036:
// 1. #/code shows a plain-language explanation instead of silently redirecting to #/chat.
// 2. #/make with 0 Spaces shows "Create a Space above to start adding pages." instead of "Create a page above".
// 3. Password sign-in <label> associates strictly with <input type="password"> (does not wrap the Show password button).
if (!globalThis.DOMRect) {
  globalThis.DOMRect = class {
    constructor(x = 0, y = 0, w = 0, h = 0) {
      this.x = x; this.y = y; this.width = w; this.height = h;
      this.top = y; this.left = x; this.right = x + w; this.bottom = y + h;
    }
  };
}
const test = require("node:test");
const assert = require("node:assert/strict");
const { startServer, withDom } = require("./v2-dom-harness.cjs");

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function ensureDomShims(d) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  if (!globalThis.ResizeObserver) globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!globalThis.window.ResizeObserver) globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
}

test("#4036: #/code is a recognized route that does not silently redirect to #/chat", async () => {
  await withDom(server, { role: "member", hash: "#/code", handler: () => undefined }, async (d) => {
    const routes = await d.ssr("/src/v2/shell/routes.ts");
    assert.equal(routes.parseHash("#/code").known, true, "#/code must be a recognized route");
    assert.equal(routes.parseHash("#/code").surface, "code");
    assert.equal(routes.hashIsUnknownSurface(), false, "#/code must not be treated as an unknown surface");
  });
});

test("#4036: #/make empty state with 0 Spaces directs user to create a Space, not a non-existent Create page button", async () => {
  const handler = (rel) => {
    const p = rel.split("?")[0];
    if (p === "/api/spaces") return { spaces: [] };
    if (p === "/api/agents/runs") return { runs: [] };
    if (p === "/api/agents/channels") return { channels: [] };
    if (p === "/api/code/tasks") return { tasks: [] };
    if (p === "/api/features") return { flags: {} };
    return undefined;
  };
  await withDom(server, { role: "member", hash: "#/make", handler }, async (d) => {
    ensureDomShims(d);
    (await d.ssr("/src/shared/request-cache.ts")).clearRequestCache();
    const { MakeSurface } = await d.ssr("/src/v2/surfaces/Make.tsx");
    const { SessionContext } = await d.ssr("/src/v2/data/session.tsx");
    const { AreasProvider } = await d.ssr("/src/v2/data/areas.tsx");
    const { UnfinishedProvider } = await d.ssr("/src/v2/lib/unfinished.tsx");
    const { WorkspaceProvider } = await d.ssr("/src/v2/data/workspace.tsx");
    const { ActiveTasksProvider } = await d.ssr("/src/v2/data/active-tasks.tsx");
    const { AgentsAvailabilityOverride } = await d.ssr("/src/v2/data/agents-availability.tsx");
    const h = d.React.createElement;
    const session = {
      user: { id: "member-1", username: "qa-member", role: "member", displayName: "QA Member" },
      authenticated: true,
      signOut: async () => {},
      refresh: async () => {},
    };
    await d.mount(
      h(SessionContext.Provider, { value: session },
        h(UnfinishedProvider, null,
          h(AreasProvider, null,
            h(WorkspaceProvider, null,
              h(ActiveTasksProvider, null,
                h(AgentsAvailabilityOverride, { value: { available: false, settled: true } },
                  h(MakeSurface))))))),
    );
    await d.waitFor(() => d.q("[data-make-pages-empty]"), { what: "Make empty state" });
    const emptyText = d.q("[data-make-pages-empty]").textContent;
    assert.match(emptyText, /Create a Space above/i, `expected Space prompt when 0 spaces exist, got: ${emptyText}`);
    assert.doesNotMatch(emptyText, /Create a page above/i);
  });
});

test("#4036: SignIn password <label> strictly labels the password input without wrapping the Show password button", async () => {
  await withDom(server, { role: "member", hash: "#/chat", handler: () => undefined }, async (d) => {
    ensureDomShims(d);
    const { SignIn } = await d.ssr("/src/v2/shell/SignIn.tsx");
    const h = d.React.createElement;
    await d.mount(
      h(SignIn, {
        onSubmit: async () => {},
        onPasskey: async () => {},
        onAcceptInvite: async () => {},
        onResetPassword: async () => {},
        onLeaveLink: () => {},
        mfa: null,
        error: undefined,
        notice: undefined,
        checking: false,
        passkeys: "unsupported",
        link: null,
      }),
    );
    await d.waitFor(() => d.q("input[type=\"password\"]"), { what: "password input" });
    const input = d.q("input[type=\"password\"]");
    const toggleBtn = d.q("button[aria-label=\"Show password\"]");
    assert.ok(input, "password input rendered");
    assert.ok(toggleBtn, "Show password button rendered");
    assert.equal(toggleBtn.closest("label"), null, "Show password button must NOT be nested inside <label>");
    const id = input.getAttribute("id");
    assert.ok(id, "password input has an id");
    const label = d.q(`label[for="${id}"]`);
    assert.ok(label, "a <label htmlFor> points strictly to the password input");
    assert.equal(label.textContent.trim(), "Password");
  });
});

test("#4036: CodeRouteOff renders a plain-language explanation with Back to Chat", async () => {
  await withDom(server, { role: "member", hash: "#/code", handler: () => undefined }, async (d) => {
    ensureDomShims(d);
    const { CodeRouteOff } = await d.ssr("/src/v2/surfaces/AgentsOff.tsx");
    const { SessionContext } = await d.ssr("/src/v2/data/session.tsx");
    const { AreasProvider } = await d.ssr("/src/v2/data/areas.tsx");
    const { UnfinishedProvider } = await d.ssr("/src/v2/lib/unfinished.tsx");
    const { AgentsAvailabilityOverride } = await d.ssr("/src/v2/data/agents-availability.tsx");
    const h = d.React.createElement;
    const session = { user: { id: "m1", username: "qa-m", role: "member", displayName: "QA" }, authenticated: true, signOut: async () => {}, refresh: async () => {} };
    const wrap = (node) => h(SessionContext.Provider, { value: session },
      h(AreasProvider, null, h(UnfinishedProvider, null, h(AgentsAvailabilityOverride, { value: { available: false, settled: true } }, node))));
    await d.mount(wrap(h(CodeRouteOff)));
    await d.waitFor(() => d.q("[data-code-off]"), { what: "CodeRouteOff panel" });
    assert.match(d.q("[data-code-off]").textContent, /Code tab|administrators/i);
    assert.match(d.q("[data-code-off]").textContent, /Back to Chat/i);
  });
});

test("Code switched off: an administrator's Settings button opens the page that has the switch", async () => {
  await withDom(server, { role: "admin", hash: "#/code", handler: () => undefined }, async (d) => {
    ensureDomShims(d);
    const { CodeRouteOff } = await d.ssr("/src/v2/surfaces/AgentsOff.tsx");
    const { switchesFor } = await d.ssr("/src/v2/lib/feature-places.ts");
    const { AreasProvider } = await d.ssr("/src/v2/data/areas.tsx");
    const { UnfinishedProvider } = await d.ssr("/src/v2/lib/unfinished.tsx");
    const h = d.React.createElement;
    await d.mount(h(AreasProvider, null, h(UnfinishedProvider, null, h(CodeRouteOff))));
    const button = await d.waitFor(() => d.byText("[data-code-off] button", "Settings"), { what: "the Settings button" });
    await d.click(button);
    assert.match(d.w.location.hash, /^#\/settings\/agent$/i);
    assert.equal(switchesFor("Agent", [{ name: "codeHarness", enabled: false }]).length, 1, "the switch is on that page");
  });
});
