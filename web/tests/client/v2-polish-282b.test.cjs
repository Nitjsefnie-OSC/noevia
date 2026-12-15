'use strict';
// #282 slice B: UX polish from PB39 smoke.
// One test per item that fails on origin/main and passes after:
// - Item 3: mobile composer textarea caps height on max-md with max-h-composer-mobile and scrolls inside;
// - Item 6: stopped:true content replies render a distinct stopped marker (icon + muted text), finished replies do not;
// - Item 7: ModelPicker rows sharing a display name are disambiguated by quantisation tag while keeping sizes;
// - Item 8: plain copy for chat.thoughts / chat.why.label / chat.links.ariaNone, plus Links aria-label and title.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WS = {
  projects: [],
  freeChats: [{ id: 'chat-282b', title: 'Polish 282b chat', updatedAt: Date.now() - 60000, createdAt: Date.now() - 120000 }],
};

test('item 3: composer textarea caps height on max-md with max-h-composer-mobile and scrolls inside', async () => {
  const tokensCss = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'tokens.css'), 'utf8');
  assert.match(tokensCss, /@utility\s+max-h-composer-mobile\s*\{[^}]*0\.3[^}]*\}/, 'tokens.css defines max-h-composer-mobile');
  const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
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
    await d.waitFor(() => d.q('textarea[aria-label="Message"]'), { what: 'composer textarea' });
    const ta = d.q('textarea[aria-label="Message"]');
    const cls = ta.className.split(/\s+/);
    assert.ok(cls.includes('max-h-96'), 'desktop max-height stays max-h-96');
    assert.ok(cls.includes('max-md:max-h-composer-mobile'), 'mobile max-height uses max-md:max-h-composer-mobile');
    assert.ok(cls.includes('max-md:overflow-y-auto'), 'mobile textarea scrolls internally');
  });
});

test('item 6: stopped marker renders with icon and muted text for stopped:true content replies and not for finished ones', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
    if (rel === '/api/chats/chat-282b/history' || rel === '/api/chats/chat-282b') {
      return {
        id: 'chat-282b',
        title: 'Polish 282b chat',
        history: [
          { id: 'u1', role: 'user', content: 'First question', createdAt: 1 },
          { id: 'a1', role: 'assistant', content: 'Partial answer before stop.', stopped: true, createdAt: 2 },
          { id: 'u2', role: 'user', content: 'Second question', createdAt: 3 },
          { id: 'a2', role: 'assistant', content: 'Complete finished answer.', createdAt: 4 },
          { id: 'u3', role: 'user', content: 'Third question', createdAt: 5 },
          { id: 'a3', role: 'assistant', content: 'Stopped at the end.', stopped: true, createdAt: 6 },
        ],
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/chat/chat-282b', handler }, async (d) => {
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
    await d.waitFor(() => d.qa('[data-role="assistant"]').length === 3, { what: 'assistant replies' });
    const replies = d.qa('[data-role="assistant"]');
    const stoppedEarlier = replies[0].querySelector('[data-stopped="true"]');
    assert.ok(stoppedEarlier, 'earlier stopped content reply renders stopped marker');
    assert.ok(stoppedEarlier.querySelector('svg'), 'earlier stopped marker includes an icon');
    assert.match(stoppedEarlier.textContent, /You stopped this reply\./);

    assert.equal(replies[1].querySelector('[data-stopped="true"]'), null, 'finished reply has no stopped marker');
    assert.doesNotMatch(replies[1].textContent, /You stopped this reply\./);

    const stoppedLast = replies[2].querySelector('[data-stopped="true"]');
    assert.ok(stoppedLast, 'last stopped content reply renders stopped marker');
    assert.ok(stoppedLast.querySelector('svg'), 'last stopped marker includes an icon');
    assert.match(stoppedLast.textContent, /You stopped this reply\./);
  });
});

test('item 7: ModelPicker disambiguates rows that share a display name by quantisation tag while keeping sizes', async () => {
  const models = [
    { name: 'Synth3.5-4B-Q4_K_M.gguf', sizeGB: 4.1, loaded: false, labels: [], maxContext: 32768 },
    { name: 'Synth3.5-4B-Q6_K.gguf', sizeGB: 6.1, loaded: true, labels: [], maxContext: 32768 },
    { name: 'Fast-1B-Q4_K_M.gguf', sizeGB: 1.0, loaded: false, labels: [], maxContext: 16384 },
  ];
  const handler = (rel) => {
    if (rel === '/api/workspace') return WS;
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
        E(ModelPicker, { chatModel: { choice: null, onChoose() {} } })),
    );
    const trigger = d.q('button[aria-label^="Model "]');
    assert.ok(trigger, 'ModelPicker trigger renders');
    await d.click(trigger);
    await d.waitFor(() => d.qa('[role="menuitemradio"]').length >= 4, { what: 'model picker menu items' });
    const texts = d.qa('[role="menuitemradio"]').map((el) => el.textContent);
    assert.ok(texts.some((t) => t.includes('Synth3.5-4B-Q4_K_M') && t.includes('4.1 GB')), 'first variant keeps Q4_K_M and 4.1 GB');
    assert.ok(texts.some((t) => t.includes('Synth3.5-4B-Q6_K') && t.includes('6.1 GB')), 'second variant keeps Q6_K and 6.1 GB');
    assert.ok(texts.some((t) => t.includes('Fast-1B') && !t.includes('Fast-1B-Q4_K_M')), 'unique model drops quant tag');
  });
});

test('item 8: plain copy values for thoughts, why-model, and Links aria-label + title', async () => {
  const { EN_GB_CHAT } = await server.ssrLoadModule('/src/v2/i18n/chat/en-GB.ts');
  assert.equal(EN_GB_CHAT['chat.thoughts'], 'Reasoning');
  assert.equal(EN_GB_CHAT['chat.why.label'], 'Why this model?');
  assert.equal(EN_GB_CHAT['chat.links.ariaNone'], 'Links in this chat');
  assert.equal(EN_GB_CHAT['chat.thoughtFor.other'], 'Thought for {count} seconds');

  const handler = (rel) => (rel === '/api/workspace' ? WS : undefined);
  await withDom(server, { role: 'member', hash: '#/chat/chat-282b', handler }, async (d) => {
    const { ChatLinks } = await d.ssr('/src/v2/components/ChatLinks.tsx');
    const E = d.React.createElement;
    const chat = { id: 'chat-282b', title: 'Current chat', updatedAt: 1, createdAt: 1 };
    await d.mount(E(ChatLinks, { chat, chats: [chat], onOpen() {} }));
    await d.settle();
    const btn = d.q('button[aria-label="Links in this chat"]');
    assert.ok(btn, 'Links button has descriptive aria-label');
    assert.equal(btn.getAttribute('title'), 'Links in this chat', 'Links button has matching title');
  });
});
