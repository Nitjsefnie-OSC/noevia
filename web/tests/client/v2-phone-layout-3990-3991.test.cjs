'use strict';
// Regression tests for phone fixes:
//   - #3990: #/ai/who embedded inside Models & connections renders a single top header (no nested header.top) and phone pill bars fit/wrap without horizontal clipping.
//   - #3991: Command Palette close button is vertically centred inside .palette-field on both desktop and phone without crossing the divider border.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const WEB_ROOT = path.join(__dirname, '..', '..');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function handler(rel) {
  if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, engineView: true, modelCatalog: true, assistantSlots: true }, features: [] };
  if (rel === '/api/workspace') return { projects: [], freeChats: [] };
  if (rel === '/api/engine/models' || rel === '/api/models') return { models: [] };
  if (rel === '/api/providers') return { providers: [{ id: 'p-local', label: 'llama', driver: 'llama', baseUrl: 'http://127.0.0.1:8080', enabled: true, shared: true }] };
  if (rel === '/api/providers/drivers') return { drivers: [{ id: 'llama', label: 'llama', icon: 'cpu' }] };
  if (rel === '/api/providers/status') return { statuses: [{ id: 'p-local', ok: true, state: 'up' }] };
  if (rel === '/api/machines') return { machines: [{ id: 'm1', name: 'llama', builtIn: true }], services: [] };
  if (rel === '/api/ai/slots') return { slots: [{ slot: 'fast', label: 'Fast', providerId: 'p-local', model: 'Synthetic-Fast' }], providers: [{ id: 'p-local', label: 'llama', models: ['Synthetic-Fast'] }] };
  if (rel.startsWith('/api/engine/') || rel.startsWith('/api/auto-roles')) return { roles: {} };
  return undefined;
}

test('#3990: embedded AiSurface inside EngineSurface renders exactly one header.top and phone pill bars wrap without horizontal clipping', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: /max-width:\s*767px/.test(q), media: q, addEventListener() {}, removeEventListener() {} });
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(EngineSurface, { defaultTab: 'ai' })));
    await d.waitFor(() => d.q('[data-engine-ai-tab] [data-ai-tab="who"]'), { what: 'embedded AI Who tab' });

    const topHeaders = d.qa('header.top');
    assert.equal(topHeaders.length, 1, 'only the outer Models & connections top bar renders (no duplicate nested AI header.top)');
    assert.ok(d.q('[data-engine-ai-tab] [data-ai-embedded]'), 'embedded AI surface renders without SurfaceLayout wrapper');

    const outerBar = d.q('[data-engine-pill-tabs]');
    const innerBar = d.q('[data-ai-pill-tabs]');
    assert.ok(outerBar, 'outer pill bar present');
    assert.ok(innerBar, 'inner pill bar present');
    assert.ok(outerBar.className.includes('max-md:flex-wrap'), 'outer pill bar wraps cleanly on phone instead of clipping');
    assert.ok(innerBar.className.includes('max-md:flex-wrap'), 'inner pill bar wraps cleanly on phone instead of clipping');
    assert.ok(!outerBar.className.includes('overflow-x-auto'), 'outer pill bar does not clip active pill behind horizontal scroll');
    assert.ok(!innerBar.className.includes('overflow-x-auto'), 'inner pill bar does not clip active pill behind horizontal scroll');
  });
});

test('#3991: Command Palette close button is tagged data-slot="dialog-close" and centered within .palette-field on phone and desktop', async () => {
  const tokens = fs.readFileSync(path.join(WEB_ROOT, 'src', 'v2', 'tokens.css'), 'utf8');
  assert.match(
    tokens,
    /\[data-slot="dialog-content"\]\.palette\s*>\s*\[data-slot="dialog-close"\][^}]*@variant phone/,
    'tokens.css positions palette close button for both desktop and phone tap targets',
  );
  assert.match(
    tokens,
    /\.palette-field\s*\{[^}]*calc\(var\(--tap\)/,
    '.palette-field reserves right padding for the close button',
  );

  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    const { CommandPalette, openPalette } = await d.ssr('/src/v2/shell/CommandPalette.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(CommandPalette)));
    await d.act(async () => { openPalette(); });
    const palette = await d.waitFor(() => d.q('[data-palette]'), { what: 'Command Palette dialog' });
    const close = palette.querySelector('[data-slot="dialog-close"]');
    assert.ok(close, 'palette renders close button with data-slot="dialog-close"');
  });
});
