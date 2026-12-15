'use strict';
// Regression tests for:
//   - #3993: desktop chat thread replies and tool cards must not expand CSS grid tracks past <main> when turn stats render.
//   - #3989: desktop Tools popover uses collision-aware placement clearing the 48 px top bar, bounded flex scroll, and pinned footer.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const WEB_ROOT = path.join(__dirname, '..', '..');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const PROJECT = { id: 'p1', name: 'Synthetic', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Thread', updatedAt: 2, createdAt: 2 }], createdAt: 1, updatedAt: 1 };
const box = (id, label, extra = {}) => ({ id, label, description: 'Synthetic description', source: 'builtin', state: 'available', reason: null, active: false, tools: [{ name: `${id}_tool`, description: '', write: false, permission: 'allowed', reason: null }], ...extra });
const BOXES = [
  box('core', 'Core'),
  box('web-search', 'Web search'),
  box('offline-wikipedia', 'Offline Wikipedia'),
  box('project-docs', 'Project documents'),
  box('web-crawl', 'Web crawl'),
  box('gdrive', 'Google Drive', { personal: true }),
  box('diary', 'Diary', { personal: true }),
];

function handler(rel, method) {
  if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
  if (rel === '/api/account/preferences' && method === 'GET') return { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: 'system' };
  if (rel === '/api/chats/c1/history' && method === 'GET') {
    return {
      history: [
        { role: 'user', content: 'Synthetic question about mountain elevations and rift geology.' },
        {
          role: 'assistant',
          content: 'Synthetic answer paragraph that must stay inside the thread column without clipping behind the Live Engine panel.',
          model: 'Synthetic-Very-Long-Model-Identifier-Name-For-Overflow-Regression-Testing-IQ3_XXS',
          senderLabel: 'Auto (smart)',
          usage: { promptTokens: 4200, completionTokens: 860, totalTokens: 5060, tokensPerSecond: 64.2 },
          replyExtras: { firstTokenSeconds: 0.42, mtpRate: { accepted: 512, drafted: 640 } },
          toolCalls: [{ name: 'wiki_search', args: '{"q":"Synthetic"}', result: 'Synthetic result', done: true }],
        },
      ],
      revision: 'r1',
    };
  }
  if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: BOXES };
  if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
  if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
  if (rel.includes('/context')) return { project: null };
  return undefined;
}

test('#3993: .thread grid column uses minmax(0, 1fr) and rendered message containers carry min-w-0', async () => {
  const css = fs.readFileSync(path.join(WEB_ROOT, 'src', 'v2', 'prototype.css'), 'utf8');
  assert.match(css, /\.thread\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/, '.thread must bound its CSS grid track with minmax(0, 1fr)');
  assert.match(css, /\.msg-a\s*\{[^}]*min-width:\s*0/, '.msg-a must allow shrinking');

  await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/v2/data/chat-tools.ts')).resetChatTools();
    (await d.ssr('/src/shared/user-preferences.ts')).clearPreferences();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
    const metrics = await d.waitFor(() => d.q('[data-testid="turn-engine-metrics"]'), { what: 'turn engine metrics span' });
    const cls = (el) => new Set((el.getAttribute('class') || '').split(/\s+/));

    assert.ok(cls(metrics).has('min-w-0'), 'turn-engine-metrics span has min-w-0');
    assert.ok(cls(metrics).has('truncate'), 'turn-engine-metrics span has truncate');
    const statsRow = metrics.parentElement;
    assert.ok(cls(statsRow).has('min-w-0'), 'stats flex row has min-w-0');
    const msgA = d.q('[data-role="assistant"]');
    assert.ok(cls(msgA).has('min-w-0'), 'assistant grid child (.msg-a) has min-w-0');
    const userWrap = d.q('[data-role="user"]').parentElement;
    assert.ok(cls(userWrap).has('@container') && cls(userWrap).has('min-w-0'), '@container grid child has min-w-0');
  });
});

test('#3993: lint:v2 rejects an @container flex container missing min-w-0 and accepts one with min-w-0', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'lint-v2-3993-'));
  try {
    fs.writeFileSync(path.join(dir, 'Bad.tsx'), 'export const Bad = () => <div className="@container flex flex-col gap-3" />;\n');
    assert.throws(
      () => execFileSync(process.execPath, [path.join(WEB_ROOT, 'scripts', 'lint-v2.cjs'), dir], { stdio: 'pipe' }),
      (err) => /container-min-w/.test(String(err.stderr || err.stdout)),
      'lint:v2 must flag @container flex without min-w-0',
    );
    fs.writeFileSync(path.join(dir, 'Bad.tsx'), 'export const Bad = () => <div className="@container flex min-w-0 flex-col gap-3" />;\n');
    execFileSync(process.execPath, [path.join(WEB_ROOT, 'scripts', 'lint-v2.cjs'), dir], { stdio: 'pipe' });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('#3989: desktop Tools popover sets top-bar collision padding, bounded scroll body, and pinned footer', async () => {
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const mod = await d.ssr('/src/v2/components/ToolsSheet.tsx');
    assert.ok(mod.DESKTOP_TOOLS_COLLISION_PADDING, 'DESKTOP_TOOLS_COLLISION_PADDING exported');
    assert.ok(mod.DESKTOP_TOOLS_COLLISION_PADDING.top >= 56, 'top collision padding clears the 48 px top bar');
    assert.ok(mod.DESKTOP_TOOLS_COLLISION_PADDING.bottom >= 12, 'bottom collision padding keeps popover inside viewport');
    assert.ok(mod.DESKTOP_TOOLS_COLLISION_PADDING.left >= 12 && mod.DESKTOP_TOOLS_COLLISION_PADDING.right >= 12, 'horizontal collision padding keeps popover inside viewport');

    (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/v2/data/chat-tools.ts')).resetChatTools();
    (await d.ssr('/src/shared/user-preferences.ts')).clearPreferences();
    const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));

    await d.click(await d.waitFor(() => d.q('button[data-control="tools"]'), { what: 'Tools button' }));
    const sheet = await d.waitFor(() => d.q('[data-tools-sheet]'), { what: 'Tools sheet' });
    const popover = sheet.closest('[data-slot="popover-content"]');
    assert.ok(popover, 'rendered inside desktop PopoverContent');
    const popCls = new Set((popover.getAttribute('class') || '').split(/\s+/));
    assert.ok(popCls.has('flex') && popCls.has('flex-col') && popCls.has('overflow-hidden'), 'PopoverContent is a bounded flex column without double scrollbars');

    const scroll = sheet.querySelector('[data-tools-scroll]');
    const footer = sheet.querySelector('[data-tools-footer]');
    assert.ok(scroll, 'dedicated scrollable sections body exists');
    assert.ok(footer, 'pinned footer exists');
    assert.ok(scroll.className.includes('overflow-y-auto') && scroll.className.includes('min-h-0'), 'scroll container shrinks and scrolls cleanly');
    assert.ok(!scroll.className.includes('max-h-sheet'), 'scroll container does not fight popover available-height with max-h-sheet');
    assert.ok(footer.className.includes('shrink-0') && footer.textContent.includes('Manage connections'), 'Manage connections stays pinned in the footer');
  });

  const src = fs.readFileSync(path.join(WEB_ROOT, 'src', 'v2', 'components', 'ToolsSheet.tsx'), 'utf8');
  assert.match(src, /avoidCollisions/, 'ToolsSheet enables Radix collision handling');
  assert.match(src, /collisionPadding=\{DESKTOP_TOOLS_COLLISION_PADDING\}/, 'ToolsSheet wires desktop collision padding');
  const popSrc = fs.readFileSync(path.join(WEB_ROOT, 'src', 'v2', 'components', 'ui', 'popover.tsx'), 'utf8');
  assert.match(popSrc, /collisionPadding\s*=\s*12/, 'PopoverContent defaults collisionPadding away from 0');
});
