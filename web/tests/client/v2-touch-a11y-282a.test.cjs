'use strict';
// #282 slice A: touch and accessibility fixes from PB39 smoke.
// One test per item that fails on origin/main and passes after:
// - Item 10: sidebar chat row actions button is visible/focusable without hover at mobile width and has 44px phone hit area;
// - Item 11: user-turn edit control has a visible label and matching aria-label;
// - Item 9: sidebar chat rows are anchors with an href (#/chat/<id>);
// - Item 4: the Settings page has an h1 heading, takes focus on open, and its page list works by keyboard;
// - Item 2: Web chip has an accessible name, aria-pressed state, and container-based label (@xs:inline).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openSettingsNav } = require('./settings-nav-helper.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = {
  projects: [],
  freeChats: [{ id: 'chat-282a', title: 'Touch & a11y chat', updatedAt: Date.now() - 60000, createdAt: Date.now() - 120000 }],
};

async function mountRail(d) {
  const { Rail } = await d.ssr('/src/v2/shell/Rail.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const E = d.React.createElement;
  await d.mount(
    E(TooltipProvider, null,
      E(UnfinishedProvider, null,
        E(WorkspaceProvider, null,
          E(ActiveTasksProvider, null,
            E(AgentsAvailabilityProvider, null,
              E(Rail, { surface: 'chat', mode: 'chat', collapsed: false, rail: DEFAULT_LAYOUT.rail, onToggle() {}, onSettings() {}, agentNav: { health: { noevia: true, hermes: false, n8n: false } } })))))),
  );
  await d.waitFor(() => d.q('a[href="#/chat/chat-282a"]') || [...d.qa('button')].find((b) => /Touch & a11y chat/.test(b.textContent)), { what: 'sidebar chat row' });
}

test('item 10: sidebar row actions button is visible without hover on touch/mobile, shows on group-focus-within, and has 44px phone hit area', async () => {
  const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await mountRail(d);
    const btn = d.q('button[aria-label="Touch & a11y chat actions"]');
    assert.ok(btn, 'actions button exists');
    const cls = btn.className.split(/\s+/);
    assert.ok(cls.includes('max-md:opacity-100'), 'visible at mobile width without hover');
    assert.ok(cls.includes('[@media(hover:none)]:opacity-100'), 'visible on touch devices without hover');
    assert.ok(cls.includes('group-focus-within:opacity-100'), 'visible when row receives keyboard focus');
    assert.ok(cls.includes('focus-visible:opacity-100'), 'visible when button itself receives keyboard focus');
    assert.ok(cls.includes('phone:min-h-touch') && cls.includes('phone:min-w-touch'), '44px hit area via phone: convention');
  });
});

test('item 9: sidebar chat rows are anchors with href="#/chat/<id>" and separate from the actions button', async () => {
  const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await mountRail(d);
    const link = d.q('a[href="#/chat/chat-282a"]');
    assert.ok(link, 'chat row is an anchor with href="#/chat/chat-282a"');
    assert.match(link.textContent, /Touch & a11y chat/);
    const linkCls = link.className.split(/\s+/);
    assert.ok(linkCls.includes('no-underline'), 'row anchor is a plain neutral link (the .recent row sets its colour)');
    assert.ok(linkCls.includes('no-underline'), 'row anchor carries no-underline');
    assert.equal(linkCls.includes('text-brand'), false, 'row anchor does not carry brand link class');
    const actionsBtn = d.q('button[aria-label="Touch & a11y chat actions"]');
    assert.ok(actionsBtn, 'actions button exists');
    assert.equal(link.contains(actionsBtn), false, 'actions button is not nested inside the anchor');
  });
});

test('item 11: user-turn Edit and re-run control has a visible label and matching aria-label', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/chats/chat-282a/history' || rel === '/api/chats/chat-282a') {
      return {
        id: 'chat-282a',
        title: 'Touch & a11y chat',
        history: [
          { id: 'm1', role: 'user', content: 'Hello there', createdAt: 1 },
          { id: 'm2', role: 'assistant', content: 'Hi!', createdAt: 2 },
        ],
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat/chat-282a', handler }, async (d) => {
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const E = d.React.createElement;
    await d.mount(
      E(TooltipProvider, null,
        E(UnfinishedProvider, null,
          E(WorkspaceProvider, null, E(ChatSurface)))),
    );
    await d.waitFor(() => d.q('[data-role="user"]'), { what: 'user message turn' });
    const editBtn = d.q('[data-role="user"] button[aria-label="Edit and re-run"]');
    assert.ok(editBtn, 'user turn has Edit and re-run button');
    assert.ok(editBtn.textContent.trim().length > 0, 'edit button has a visible text label');
    assert.equal(editBtn.textContent.trim(), 'Edit and re-run');
  });
});

test('item 4: the Settings page has an h1 heading that names it, and focus moves to it when a page opens; the page list works by keyboard', async () => {
  await withDom(server, { hash: '#/settings/appearance', role: 'member', handler: () => json({}, 404) }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(Host));
    await d.settle();
    // The page is in the main pane, not a dialog, so there is no dialog name to point at: the h1 is the heading of the page.
    const page = d.q('[data-settings-page]');
    assert.ok(page, 'Settings page is open');
    assert.equal(d.q('[role="dialog"]'), null, 'and it is not a dialog');
    const h1 = page.querySelector('h1');
    assert.ok(h1, 'Settings page has an h1 heading');
    assert.equal(h1.textContent.trim(), 'Appearance');
    assert.equal(h1.getAttribute('tabindex'), '-1', 'the heading can take focus without joining the tab order');
    assert.equal(d.w.document.activeElement, h1, 'focus moves to the page heading on open');
    // The list of pages is a labelled nav of real buttons: reachable by Tab and operated by Enter or Space, which a button turns into a click.
    const nav = page.querySelector('nav[aria-label="Settings pages"]');
    assert.ok(nav, 'a labelled list of pages');
    const buttons = [...nav.querySelectorAll('button')];
    assert.equal(buttons.length, nav.querySelectorAll('[data-settings-page-btn], [data-settings-group-btn]').length, 'every button is a group or a page');
    assert.equal(nav.querySelectorAll('[data-settings-group-btn]').length, 6);
    for (const b of buttons) { assert.equal(b.type, 'button', b.textContent); assert.notEqual(b.getAttribute('tabindex'), '-1', `${b.textContent} stays in the tab order`); }
    assert.equal(nav.querySelectorAll('[aria-current="page"]').length, 1, 'one open page is marked');
    nav.querySelector('[data-settings-group-btn="chat-assistant"]').focus();
    await d.click(d.w.document.activeElement);
    await d.settle(60);
    const h1After = page.querySelector('h1');
    assert.equal(h1After.textContent.trim(), 'General');
    assert.equal(d.w.document.activeElement, h1After, 'focus moves to the heading of the page that opened');
    assert.equal(d.w.location.hash, '#/settings/general');
  });
});

test('item 2: the Tools button has an accessible name, aria-expanded state, and a container-query visible label', async () => {
  await withDom(server, { role: 'member', hash: '#/chat', handler: () => undefined }, async (d) => {
    const { Composer } = await d.ssr('/src/v2/components/Composer.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const E = d.React.createElement;
    await d.mount(E(TooltipProvider, null, E(UnfinishedProvider, null, E(Composer, { onSend() {}, toolsChat: { chatId: 'a11y-chat', home: null } }))));
    await d.settle();
    const btn = d.q('button[data-control="tools"]');
    assert.ok(btn, 'the Tools button');
    assert.equal(btn.getAttribute('aria-label'), 'Tools');
    assert.equal(btn.getAttribute('aria-expanded'), 'false');
    const labelSpan = btn.querySelector('span');
    assert.ok(labelSpan, 'the Tools button has a label span');
    assert.equal(labelSpan.textContent.trim(), 'Tools');
    assert.ok(labelSpan.className.split(/\s+/).includes('@xs:inline'), 'the label uses @container (@xs:inline) rather than sm:inline');
    await d.click(btn);
    assert.equal(btn.getAttribute('aria-expanded'), 'true');
  });
});
