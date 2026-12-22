'use strict';
// #281: at mobile width (< 768px), tapping the empty-chat composer's "Auto" model chip must open
// the bottom sheet (aria-expanded="true", model list visible) and choosing a model must close it.
// In real browsers, max-md:focus-within on the empty-home wrapper collapsed the greeting synchronously
// on mousedown focus, shifting the chip out from under the pointer before mouseup/click.
// jsdom does not run real hit-testing, so the coordinate jump is caught by qa/v2-mobile-model-picker-281.cjs,
// while this DOM test verifies mobile drawer open/close and that focusing the chip does not rely on :focus-within collapse.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = [
  { name: 'Synthetic-Alpha', sizeGB: 4.5, loaded: true, labels: [], maxContext: 32768, suggested: false, chatCapable: true, servable: true },
  { name: 'Synthetic-Beta', sizeGB: 8.2, loaded: false, labels: [], maxContext: 32768, suggested: false, chatCapable: true, servable: true },
];

function mobileWorld() {
  const w = { free: [], saves: [] };
  w.handler = (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: w.free };
    if (rel === '/api/features') return { flags: { perChatModel: true } };
    if (rel === '/api/freechats' && method === 'POST') { w.free = body.chats; return { ok: true }; }
    if (rel === '/api/models/installed') return MODELS;
    if (rel === '/api/providers' && method === 'GET') return { providers: [{ id: 'default', label: 'Local inference', baseUrl: 'http://engine/v1', isDefault: true, managed: true }] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: false };
    if (rel.startsWith('/api/chats/') && rel.endsWith('/history')) return method === 'GET' ? { history: [], revision: 'r0' } : { ok: true, revision: 'r1' };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
  return w;
}

test('#281 mobile: tapping Auto opens the model sheet (aria-expanded true, list visible) and choosing a model closes it', async () => {
  const w = mobileWorld();
  await withDom(server, { role: 'member', hash: '#/chat', handler: w.handler }, async (d) => {
    d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} });
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();

    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    await d.waitFor(() => d.q('button[aria-label^="Model "]'), { what: 'model chip' });
    await d.settle(200);

    const chip = () => d.q('button[aria-label^="Model "]');
    assert.equal(chip().getAttribute('aria-expanded'), 'false', 'starts closed');
    assert.equal(chip().getAttribute('aria-haspopup'), 'dialog', 'uses mobile Drawer trigger');

    // Focusing the chip (as mousedown/pointerdown does before click) must not trigger a greeting collapse
    // (:focus-within). The message box is docked outside the greeting block, so its own focus moves nothing either (#244/#3565).
    await d.act(async () => { chip().focus(); });
    const greeting = d.q('h1');
    const homeWrapper = greeting?.closest('div.chat-home');
    assert.ok(homeWrapper, 'empty-chat greeting wrapper is mounted');
    assert.equal(/focus-within/.test(homeWrapper.className), false, 'empty-chat wrapper must not collapse on focus-within (breaks button taps in real browsers)');
    assert.equal(/group-focus-within/.test(greeting.className), false, 'greeting heading must not hide on group-focus-within');
    assert.equal(homeWrapper.matches(':has(textarea:focus)'), false, 'focusing model chip does not match :has(textarea:focus)');

    const box = d.q('textarea');
    await d.act(async () => { box.focus(); });
    assert.equal(homeWrapper.contains(box), false, 'the message box is docked outside the greeting block');
    assert.ok(box.closest('[data-home-docked] .dock'), 'in the dock at the bottom');
    await d.act(async () => { box.blur(); });

    await d.click(chip());
    await d.waitFor(() => d.q('[role="dialog"] [role="menuitemradio"]'), { what: 'model picker drawer list' });

    assert.equal(chip().getAttribute('aria-expanded'), 'true', 'aria-expanded is true when sheet opens');
    const items = d.qa('[role="dialog"] [role="menuitemradio"]');
    const labels = items.map((el) => el.querySelector('span span')?.textContent.trim());
    // Listed by capability tier, larger tier first (an 8.2 GB model is Balanced, a 4.5 GB one is Swift).
    assert.deepEqual(labels, ['Auto', 'Synthetic-Beta', 'Synthetic-Alpha'], 'drawer lists Auto and installed chat models');

    const alphaRow = items.find((el) => el.textContent.includes('Synthetic-Alpha'));
    assert.ok(alphaRow, 'Synthetic-Alpha option is visible');
    await d.click(alphaRow);
    await d.waitFor(() => !d.q('[role="dialog"]'), { what: 'model picker drawer to close' });

    assert.equal(chip().getAttribute('aria-expanded'), 'false', 'aria-expanded returns to false after choosing a model');
    assert.equal(chip().getAttribute('aria-label'), 'Model Synthetic-Alpha', 'chip displays the chosen model');
  });
});
