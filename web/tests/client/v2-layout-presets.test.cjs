'use strict';
// Slice 10b (Settings > Layout > Simple / Standard / Pro presets):
// Miniature screen preset tiles wire real live layout state (density, inspector, quickPills, suggestions, agentRail, agentRecent),
// support undo/redo, and persist across reloads.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('applyLayoutPreset maps Simple, Standard, and Pro to real live layout settings', async () => {
  const m = await server.ssrLoadModule('/src/v2/shell/layout-model.ts');
  assert.equal(typeof m.applyLayoutPreset, 'function', 'applyLayoutPreset exported');

  const simple = m.applyLayoutPreset(m.DEFAULT_LAYOUT, 'simple');
  assert.equal(simple.preset, 'simple');
  assert.equal(simple.density, 'comfortable');
  assert.equal(simple.inspector, 'collapsed');
  assert.equal(simple.quickPills, 'hide');
  assert.equal(simple.agentRecent, 'hide');
  assert.equal(simple.agentRail.find((e) => e.id === 'workflows')?.visible, false, 'Simple hides the one movable Agents row');
  assert.deepEqual(simple.agentRail.map((e) => e.id), ['workflows'], 'the Agents list has one movable row (L38 PR 3)');

  const pro = m.applyLayoutPreset(simple, 'pro');
  assert.equal(pro.preset, 'pro');
  assert.equal(pro.density, 'compact');
  assert.equal(pro.inspector, 'pinned');
  assert.equal(pro.quickPills, 'show');
  assert.equal(pro.suggestions, 'hide');
  assert.equal(pro.agentRecent, 'show');
  assert.equal(pro.agentRail.every((e) => e.visible), true);

  const std = m.applyLayoutPreset(pro, 'standard');
  assert.equal(std.preset, 'standard');
  assert.equal(std.density, 'comfortable');
  assert.equal(std.inspector, 'auto');
  assert.equal(std.suggestions, 'show');
  assert.equal(std.agentRail.every((e) => e.visible), true);
});

test('LayoutPresetTiles switches presets live, shows checkmark, supports Undo, and persists', async () => {
  const handler = (rel) => {
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel === '/api/features') return { flags: {}, features: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const { LayoutHistoryBar, LayoutPresetTiles } = await d.ssr('/src/v2/shell/LayoutEditor.tsx');
    assert.equal(typeof LayoutPresetTiles, 'function', 'LayoutPresetTiles exported');

    function Host() {
      const layoutState = useLayout();
      return d.React.createElement(
        'div',
        null,
        d.React.createElement(LayoutHistoryBar, { layoutState }),
        d.React.createElement(LayoutPresetTiles, { layoutState }),
        d.React.createElement('output', { 'data-live-state': '' }, `${layoutState.layout.preset}:${layoutState.layout.density}:${layoutState.layout.inspector}`),
      );
    }

    await d.mount(d.React.createElement(Host));
    await d.settle(80);

    // Initially Standard is checked with crisp checkmark
    const stdBtn = d.q('[data-layout-preset="standard"]');
    const proBtn = d.q('[data-layout-preset="pro"]');
    const simpleBtn = d.q('[data-layout-preset="simple"]');
    assert.ok(stdBtn && proBtn && simpleBtn, 'all 3 preset tiles rendered');
    assert.equal(stdBtn.getAttribute('aria-checked'), 'true');
    assert.ok(stdBtn.querySelector('[data-preset-check]'), 'active tile shows checkmark');

    // Click Pro -> live state updates + persists in localStorage
    await d.click(proBtn);
    await d.settle(60);
    assert.equal(proBtn.getAttribute('aria-checked'), 'true');
    assert.equal(d.q('[data-live-state]').textContent, 'pro:compact:pinned');
    assert.equal(JSON.parse(d.w.localStorage.getItem('noevia.v2.layout')).preset, 'pro');

    // Click Simple -> live state updates
    await d.click(simpleBtn);
    await d.settle(60);
    assert.equal(simpleBtn.getAttribute('aria-checked'), 'true');
    assert.equal(d.q('[data-live-state]').textContent, 'simple:comfortable:collapsed');

    // Click Undo -> returns to Pro
    await d.click(d.q('[data-layout-undo]'));
    await d.settle(60);
    assert.equal(proBtn.getAttribute('aria-checked'), 'true');
    assert.equal(d.q('[data-live-state]').textContent, 'pro:compact:pinned');
  });
});
