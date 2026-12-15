'use strict';
// #282 slice C: mobile nav, Settings discoverability, reply density, and ModelPicker project default label.
// One test per item that fails on origin/main and passes after:
// 1. History button aria-label and visible SheetTitle read "Chats and projects";
// 2. AccountRow (with Settings gear, the sheet's one Settings control) is pinned to the history sheet footer;
// 3. More sheet has visible heading "More" and two groups: Workspace (Projects, Assistants) and System (AI, Models, Settings);
// 4. Desktop rail has one Settings control, a row above AccountRow that calls openSettings (no second gear);
// 5. Assistant reply action row hides inline stats/sender on max-md behind a tap-accessible Info button (md:hidden) that opens a popover;
// 6. User turn "Edit and re-run" keeps visible label at @md container width and hides it below @md, keeping aria-label and title;
// 7. Frame suggestion card (Accept/Dismiss) renders only for the latest user turn;
// 8. ModelPicker projectName uses displayNamer so an inherited project default gets the same disambiguated label as the rows.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = {
  projects: [{ id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 }],
  freeChats: [{ id: 'c1', title: 'Live chat', updatedAt: 2, createdAt: 1 }],
};

async function mountMobileShell(d) {
  d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} });
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { AiAvailabilityProvider } = await d.ssr('/src/v2/data/ai-availability.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(
    E(UnfinishedProvider, null,
      E(WorkspaceProvider, null,
        E(ActiveTasksProvider, null,
          E(AgentsAvailabilityProvider, null,
            E(AiAvailabilityProvider, null,
              E(AreasProvider, null, E(AppShell))))))),
  );
  await d.waitFor(() => d.q('nav[aria-label="Main"]'), { what: 'the bottom bar' });
  await d.settle(200);
}

test('1. mobile history button and sheet title read "Chats and projects"', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/workspace' ? WS : undefined) }, async (d) => {
    await mountMobileShell(d);
    const btn = d.q('button[aria-label="Chats and projects"]');
    assert.ok(btn, 'top-left button has aria-label="Chats and projects"');
    await d.click(btn);
    const dlg = d.q('[role="dialog"]');
    assert.ok(dlg, 'history sheet opens');
    const title = dlg.querySelector('h2');
    assert.ok(title, 'history sheet has a visible heading');
    assert.equal(title.textContent.trim(), 'Chats and projects');
    assert.equal(title.className.split(/\s+/).includes('sr-only'), false, 'SheetTitle is visible');
  });
});

test('2. history sheet footer pins the one profile button (its menu holds Settings); there is no gear beside it', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/workspace' ? WS : undefined) }, async (d) => {
    await mountMobileShell(d);
    await d.click(d.q('button[aria-label="Chats and projects"]'));
    const dlg = d.q('[role="dialog"]');
    assert.ok(dlg, 'history sheet opens');
    const accountBtn = dlg.querySelector('button[aria-label^="Account:"]');
    assert.ok(accountBtn, 'the profile button is present in the history sheet');
    assert.equal(dlg.querySelector('button[aria-label="Settings"]'), null, 'and there is no second Settings control beside it');
    await d.act(async () => { accountBtn.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    await d.click(await d.waitFor(() => d.byText('[role=menuitem]', 'Settings'), { what: 'Settings in the profile menu' }));
    await d.waitFor(() => d.q('input[type="search"][aria-label="Search settings"]'), { what: 'Settings dialog' });
  });
});

test('3. More sheet has visible heading "More" and Workspace / System groups', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/spaces') return { spaces: [] };
    if (rel === '/api/specialists') return { specialists: [] };
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/providers/status') return { providers: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountMobileShell(d);
    const moreBtn = [...d.qa('nav[aria-label="Main"] button')].find((b) => b.textContent.trim() === 'More');
    assert.ok(moreBtn, 'More button in bottom bar');
    await d.click(moreBtn);
    const dlg = d.q('[role="dialog"]');
    assert.ok(dlg, 'More drawer opens');
    const heading = dlg.querySelector('h2');
    assert.ok(heading && heading.textContent.trim() === 'More', 'More drawer has visible "More" heading');
    assert.equal(heading.className.split(/\s+/).includes('sr-only'), false, 'More heading is visible');

    const items = [...dlg.querySelectorAll('div, button')]
      .filter((n) => n.children.length === 0 || n.tagName === 'BUTTON')
      .map((n) => n.textContent.trim());
    const at = (s) => items.indexOf(s);
    assert.ok(at('Workspace') >= 0 && at('System') > at('Workspace'), `Workspace before System: ${items.join('|')}`);
    const workspace = items.slice(at('Workspace') + 1, at('System'));
    const system = items.slice(at('System') + 1);
    assert.ok(workspace.includes('Projects'), `Workspace holds Projects: ${workspace.join('|')}`);
    assert.equal(items.includes('Spaces'), false, `Spaces is not offered: ${items.join('|')}`);
    assert.ok(workspace.includes('Assistants'), `Workspace holds Assistants: ${workspace.join('|')}`);
    assert.ok(system.includes('Models'), `System holds Models: ${system.join('|')}`);
    assert.ok(system.includes('Models'), `System holds Models: ${system.join('|')}`);
    assert.ok(!system.includes('Settings'), `no Settings row in System: ${system.join('|')}`);
    assert.equal(dlg.querySelectorAll('[data-profile-button]').length, 1, 'the profile button is the one way to Settings');
    assert.equal(dlg.querySelector('button[aria-label="Settings"]'), null, 'no second Settings control beside the name');
  });
});

test('4. desktop rail has exactly one Settings control, the profile menu item, that calls openSettings', async () => {
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel) => (rel === '/api/workspace' ? WS : undefined) }, async (d) => {
    const { Rail } = await d.ssr('/src/v2/shell/Rail.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    let opened = 0;
    const E = d.React.createElement;
    await d.mount(
      E(TooltipProvider, null,
        E(UnfinishedProvider, null,
          E(WorkspaceProvider, null,
            E(ActiveTasksProvider, null,
              E(AgentsAvailabilityProvider, null,
                E(Rail, { surface: 'chat', mode: 'chat', collapsed: false, rail: [{ id: 'projects', visible: true }], onToggle() {}, onSettings: () => { opened += 1; }, agentNav: { health: { noevia: true, hermes: false, n8n: false } } })))))),
    );
    await d.settle(150);
    const nav = d.q('nav[aria-label="Main"]');
    const buttons = [...nav.querySelectorAll('button')];
    const accountRow = nav.querySelector('button[aria-label^="Account:"]');
    assert.equal(buttons.find((b) => b.textContent.trim() === 'Settings'), undefined, 'no Settings row in the rail');
    assert.equal(nav.querySelector('button[aria-label="Settings"]'), null, 'no gear beside the name');
    await d.act(async () => { accountRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
    const items = d.qa('[role=menuitem]').filter((i) => i.textContent.trim() === 'Settings');
    assert.equal(items.length, 1, 'the profile menu has the one Settings item');
    await d.click(items[0]);
    assert.equal(opened, 1, 'clicking it calls onSettings/openSettings');
  });
});

test('5. assistant reply row hides inline stats on max-md behind an Info button that opens a popover', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/chats/c1/history' || rel === '/api/chats/c1') {
      return {
        id: 'c1',
        title: 'Live chat',
        history: [
          { id: 'u1', role: 'user', content: 'Hello', createdAt: 1 },
          { id: 'a1', role: 'assistant', content: 'Hi there', model: 'Synth-7B', stats: { tokensPerSecond: 32.5, completionTokens: 24, elapsedMs: 1200 }, createdAt: 2 },
        ],
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const E = d.React.createElement;
    await d.mount(E(TooltipProvider, null, E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ChatSurface)))));
    await d.waitFor(() => d.q('[data-role="assistant"]'), { what: 'assistant reply' });
    const reply = d.q('[data-role="assistant"]');
    const inlineStats = [...reply.querySelectorAll('span')].find((s) => s.textContent.includes('tok/s'));
    assert.ok(inlineStats, 'inline stats span exists for desktop');
    assert.ok(inlineStats.className.split(/\s+/).includes('max-md:hidden'), 'inline stats span is hidden on max-md');

    const infoBtn = reply.querySelector('button[aria-label="Reply details"]');
    assert.ok(infoBtn, 'Info button exists with aria-label="Reply details"');
    const btnCls = infoBtn.className.split(/\s+/);
    assert.ok(btnCls.includes('md:hidden'), 'Info button is only shown on mobile (md:hidden)');
    assert.ok(btnCls.includes('phone:min-h-touch') && btnCls.includes('phone:min-w-touch'), 'Info button has 44px phone hit area');

    await d.click(infoBtn);
    await d.waitFor(() => d.q('[data-slot="popover-content"]'), { what: 'stats popover' });
    const pop = d.q('[data-slot="popover-content"]');
    assert.match(pop.textContent, /32\.5 tok\/s/, 'popover reveals the reply stats');
  });
});

test('6. user turn Edit and re-run uses @container + hidden @md:inline while keeping aria-label and title', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/chats/c1/history' || rel === '/api/chats/c1') {
      return { id: 'c1', title: 'Live chat', history: [{ id: 'u1', role: 'user', content: 'Hello', createdAt: 1 }] };
    }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat/c1', handler }, async (d) => {
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const E = d.React.createElement;
    await d.mount(E(TooltipProvider, null, E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ChatSurface)))));
    await d.waitFor(() => d.q('[data-role="user"]'), { what: 'user turn' });
    const userTurn = d.q('[data-role="user"]');
    assert.ok(userTurn.parentElement.className.split(/\s+/).includes('@container'), 'user turn sits inside an @container');
    const editBtn = userTurn.querySelector('button[aria-label="Edit and re-run"]');
    assert.ok(editBtn, 'Edit and re-run button has aria-label');
    assert.equal(editBtn.getAttribute('title'), 'Edit and re-run', 'Edit and re-run button has title');
    const labelSpan = editBtn.querySelector('span');
    assert.ok(labelSpan, 'Edit and re-run label span exists');
    const cls = labelSpan.className.split(/\s+/);
    assert.ok(cls.includes('hidden') && cls.includes('@md:inline'), 'label is hidden below @md and inline at @md+');
  });
});

test('7. frame suggestion card renders once, under the first user turn it was made from (web#297 Round 1: it no longer moves down with each turn)', async () => {
  const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
  const handler = (rel, method) => {
    if (rel === '/api/features') return { flags: { chatFraming: true } };
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/chat') return sse({ type: 'delta', text: 'Reply.' }, { type: 'done', model: 'm' });
    if (rel === '/api/chat-framing/suggest') return { frame: { projectId: 'p1', kind: 'idea', tags: ['food'], links: [], confirmed: false, source: 'suggested' } };
    if (rel === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (rel === '/api/freechats' && method === 'POST') return { ok: true };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const E = d.React.createElement;
    await d.mount(E(TooltipProvider, null, E(WorkspaceProvider, null, E(ChatSurface))));
    await d.waitFor(() => d.q('textarea[aria-label="Message"]'), { what: 'composer' });

    const acceptButtons = () => [...d.qa('button')].filter((b) => b.textContent.trim() === 'Accept');
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'First turn');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => acceptButtons().length > 0, { what: 'suggestion card after first turn' });

    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Second turn');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.waitFor(() => d.qa('[data-role="user"]').length === 2, { what: 'second user turn' });
    await d.settle(150);

    const turns = d.qa('[data-role="user"]');
    assert.equal(acceptButtons().length, 1, 'only one suggestion card renders');
    assert.equal([...turns[0].parentElement.querySelectorAll('button')].some((b) => b.textContent.trim() === 'Accept'), true, 'the first turn keeps the suggestion card');
    assert.equal([...turns[1].parentElement.querySelectorAll('button')].some((b) => b.textContent.trim() === 'Accept'), false, 'the latest turn does not take it');
  });
});

test('8. ModelPicker projectName uses displayNamer for disambiguated inherited project default', async () => {
  const models = [
    { name: 'Synth3.5-4B-Q4_K_M.gguf', sizeGB: 4.1, loaded: false, labels: [], maxContext: 32768 },
    { name: 'Synth3.5-4B-Q6_K.gguf', sizeGB: 6.1, loaded: true, labels: [], maxContext: 32768 },
  ];
  const project = { id: 'p1', name: 'Kitchen', routing: 'manual', model: 'Synth3.5-4B-Q4_K_M.gguf', goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 };
  const handler = (rel) => {
    if (rel === '/api/workspace') return { projects: [project], freeChats: [] };
    if (rel === '/api/models/installed') return models;
    if (rel === '/api/reasoning-settings') return { default: 'default', admin: false };
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const E = d.React.createElement;
    await d.mount(
      E(WorkspaceProvider, null,
        E(ModelPicker, { project, chatModel: { choice: { routing: 'manual', model: 'Synth3.5-4B-Q6_K.gguf' }, onChoose() {}, onClear() {} } })),
    );
    await d.click(d.q('button[aria-label^="Model"]'));
    await d.waitFor(() => d.qa('[role="menuitem"]').length >= 1, { what: 'use project default item' });
    const inherited = d.qa('[role="menuitem"]').find((el) => el.textContent.includes('Use the project default'));
    assert.ok(inherited, 'Use the project default row is rendered');
    assert.match(inherited.textContent, /Synth3\.5-4B-Q4_K_M/, 'inherited project default uses disambiguated label');
  });
});
