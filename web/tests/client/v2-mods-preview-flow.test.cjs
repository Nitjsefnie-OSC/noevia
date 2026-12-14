'use strict';
// Mods choose -> preview -> apply / decline -> undo flow + JSON export.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('ModsPane supports choose -> preview -> decline (no install) and choose -> preview -> apply -> undo', async () => {
  await withDom(server, {}, async (d) => {
    const { ModsPane } = await d.ssr('/src/v2/shell/ModsPane.tsx');
    const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
    const E = d.React.createElement;
    function Host() {
      const modsState = useMods();
      return E(ModsPane, { modsState });
    }
    await d.mount(E(Host));
    const choice = d.w.document.querySelector('[data-mods-choice="oled-ink"]');
    assert.ok(choice, 'curated choice card rendered');

    // Choose -> Preview -> Decline leaves installed list empty
    await d.click(choice);
    await d.waitFor(() => d.w.document.querySelector('[data-mods-preview]'));
    assert.ok(d.w.document.querySelector('[data-mods-preview-card]'), 'compact UI preview rendered');
    await d.click(d.w.document.querySelector('[data-mods-decline]'));
    await d.waitFor(() => !d.w.document.querySelector('[data-mods-preview]'));
    assert.equal(d.w.document.querySelectorAll('[data-mods-remove]').length, 0, 'declined mod was not installed');

    // Choose -> Preview -> Apply installs mod and shows Undo
    await d.click(choice);
    await d.waitFor(() => d.w.document.querySelector('[data-mods-apply]'));
    await d.click(d.w.document.querySelector('[data-mods-apply]'));
    await d.waitFor(() => d.w.document.querySelector('[data-mods-undo-btn]'));
    assert.equal(d.w.document.querySelectorAll('[data-mods-remove]').length, 1, 'applied mod installed');

    // Undo removes the just-applied mod
    await d.click(d.w.document.querySelector('[data-mods-undo-btn]'));
    await d.waitFor(() => d.w.document.querySelectorAll('[data-mods-remove]').length === 0);
  });
});
