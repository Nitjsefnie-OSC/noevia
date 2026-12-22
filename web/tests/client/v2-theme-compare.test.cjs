'use strict';
// Themes: hold one to see it, Compare with the one you had, Undo. Looking never saves.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function open(d) {
  const { ThemePicker } = await d.ssr('/src/v2/shell/ThemePicker.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const Host = ({ shown = true }) => { const themeState = useTheme(); return shown ? d.React.createElement(ThemePicker, { themeState }) : null; };
  await d.mount(d.React.createElement(Host));
  await d.settle();
  const root = d.w.document.documentElement;
  return {
    root,
    saved: () => JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance') ?? 'null')?.preset ?? 'burgundy',
    tile: (id) => d.q(`.swatch i[data-preset="${id}"]`).parentElement,
    fire: (el, type, at = {}) => d.act(async () => {
      const e = new d.w.MouseEvent(type, { bubbles: type !== 'pointerleave', cancelable: true, button: 0, clientX: 10, clientY: 10, ...at });
      el.dispatchEvent(e);
    }),
    wait: (ms) => d.act(async () => { await new Promise((r) => setTimeout(r, ms)); }),
  };
}

test('a tap picks and saves; Compare shows the one before and back; Undo returns to it', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { root, saved, tile } = await open(d);
    assert.equal(d.q('[data-theme-compare]'), null, 'nothing to compare yet');
    await d.click(tile('cobalt'));
    assert.equal(root.dataset.preset, 'cobalt');
    assert.equal(saved(), 'cobalt');
    const compare = () => d.byText('button', 'Compare');
    await d.click(compare());
    assert.equal(root.dataset.preset, undefined, 'the one before (burgundy) is on screen');
    assert.equal(compare().getAttribute('aria-pressed'), 'true');
    assert.equal(saved(), 'cobalt', 'looking saves nothing');
    await d.click(compare());
    assert.equal(root.dataset.preset, 'cobalt');
    await d.click(d.byText('button', 'Undo'));
    assert.equal(root.dataset.preset, undefined);
    assert.equal(saved(), 'burgundy');
    assert.equal(d.q('[data-theme-compare]'), null);
  });
});

test('holding shows a theme until you let go, and the click that ends a hold picks nothing', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { root, saved, tile, fire, wait } = await open(d);
    await fire(tile('pine'), 'pointerdown');
    assert.equal(root.dataset.preset, undefined, 'not at once');
    await wait(380);
    assert.equal(root.dataset.preset, 'pine');
    assert.deepEqual(d.qa('.swatch[data-held]'), [tile('pine')], 'the held one is marked');
    assert.equal(tile('burgundy').getAttribute('aria-pressed'), 'true', 'the chosen one keeps its ring');
    await fire(tile('pine'), 'pointerup');
    assert.equal(d.q('.swatch[data-held]'), null);
    await d.click(tile('pine'));
    assert.equal(root.dataset.preset, undefined, 'back');
    assert.equal(saved(), 'burgundy');
    await d.click(tile('pine'));
    assert.equal(saved(), 'pine', 'the next tap is a tap');
  });
});

test('a finger that scrolls is not a hold', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { root, tile, fire, wait } = await open(d);
    await fire(tile('pine'), 'pointerdown');
    await fire(tile('pine'), 'pointermove', { clientY: 40 });
    await wait(380);
    assert.equal(root.dataset.preset, undefined);
  });
});
