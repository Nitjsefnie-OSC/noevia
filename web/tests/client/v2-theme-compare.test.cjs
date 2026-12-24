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
  const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
  const { useColorSource } = await d.ssr('/src/v2/shell/color-source.ts');
  let state;
  const Host = ({ shown = true }) => { const mods = useMods(); const themeState = useTheme(mods.activeThemeOverrides); const colors = useColorSource(themeState, mods); state = themeState; return shown ? d.React.createElement(ThemePicker, { themeState, colors }) : null; };
  await d.mount(d.React.createElement(Host));
  await d.settle();
  const root = d.w.document.documentElement;
  return {
    root,
    all: () => JSON.parse(d.w.localStorage.getItem('noevia.v2.appearance') ?? 'null'),
    change: (part) => d.act(async () => { state.setAppearance({ ...state.appearance, ...part }); }),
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
    const compare = () => d.q('[data-theme-compare] button');
    const shown = () => d.qa('.swatch[data-shown]');
    const line = () => d.q('[data-theme-line]').textContent;
    assert.equal(line(), 'Hold one to see it.');
    assert.equal(compare().textContent.trim(), 'Compare');
    assert.deepEqual(shown(), [tile('cobalt')]);
    await d.click(compare());
    assert.equal(root.dataset.preset, undefined, 'the one before (burgundy) is on screen');
    assert.equal(compare().textContent.trim(), 'Show Midnight Cobalt', 'the button says what it does next');
    assert.deepEqual(shown(), [tile('burgundy')], 'the outline is on the theme you see');
    assert.equal(tile('cobalt').getAttribute('aria-pressed'), 'true', 'the check stays on the saved one');
    assert.equal(line(), 'Showing Noevia Burgundy');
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
    assert.equal(tile('burgundy').getAttribute('aria-pressed'), 'true', 'the chosen one keeps its check');
    assert.deepEqual(d.qa('.swatch[data-shown]'), [tile('pine')], 'the outline is on the one on screen');
    assert.equal(d.q('[data-theme-line]').textContent, 'Showing Forest Pine');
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

test('Undo puts back the theme only: a setting changed since then stays', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { all, change, tile } = await open(d);
    await d.click(tile('cobalt'));
    await change({ reduceMotion: true, trueBlack: false, radius: 'sharp' });
    await d.click(d.byText('button', 'Undo'));
    const now = all();
    assert.equal(now.preset, 'burgundy');
    assert.deepEqual([now.reduceMotion, now.trueBlack, now.radius], [true, false, 'sharp']);
  });
});

test('a setting changed during Compare shows at once, and Compare stays on', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { root, change, tile } = await open(d);
    await d.click(tile('cobalt'));
    await d.click(d.byText('button', 'Compare'));
    const shown = () => JSON.stringify([root.dataset, root.getAttribute('style')]);
    const was = shown();
    await change({ reduceMotion: true });
    assert.notEqual(shown(), was, 'the page follows the switch');
    assert.equal(root.dataset.preset, undefined, 'still showing the one before');
    assert.equal(d.q('[data-theme-compare] button').textContent.trim(), 'Show Midnight Cobalt');
  });
});

test('a colour of your own during Compare ends it and is on screen', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { root, change, tile } = await open(d);
    await d.click(tile('cobalt'));
    await d.click(d.byText('button', 'Compare'));
    await change({ custom: { bg: '#101820', surface: '#182430', text: '#f0f4f8', accent: '#ff8800' } });
    assert.equal(root.dataset.custom, 'on');
    assert.equal(root.style.getPropertyValue('--accent'), '#ff8800');
    await d.click(tile('pine'));
    assert.equal(root.dataset.preset, 'pine');
    assert.equal(d.q('[data-theme-compare] button').textContent.trim(), 'Compare');
  });
});

test('a hold let go somewhere else does not eat the next press', async () => {
  await withDom(server, { handler: () => json({}, 404) }, async (d) => {
    const { saved, tile, fire, wait } = await open(d);
    await fire(tile('pine'), 'pointerdown');
    await wait(380);
    await fire(tile('pine'), 'pointerleave');
    await fire(d.w.document.body, 'pointerup');
    await wait(350);
    await d.click(tile('slate')); // Enter on a theme is a click without a pointer press
    assert.equal(saved(), 'slate');
  });
});
