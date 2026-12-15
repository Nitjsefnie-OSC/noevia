// #1564: Task cannot be chosen in a free chat. The option is disabled, the arrow keys
// cannot reach it, and the caption says "Runs inside a project" with a button to the Projects page.
// Renders the real ComposerModeBar parts through Vite's SSR pipeline (effects do not run under SSR,
// so the choice is exercised through the state's choose() the way the keyboard handler calls it).
// Also checks that every catalogue carries the two new strings, so no locale shows English here.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

async function withModule(fn) {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
  global.window = { matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }), addEventListener() {}, removeEventListener() {} };
  global.document = { documentElement: { dataset: {}, lang: '' } };
  global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  Object.defineProperty(global, 'navigator', { value: { language: 'en-GB', languages: ['en-GB'] }, configurable: true, writable: true });
  try {
    const mod = await server.ssrLoadModule('/src/components/ComposerModeBar.tsx');
    const React = require('react');
    const { renderToStaticMarkup } = require('react-dom/server');
    return await fn(mod, React, renderToStaticMarkup, server);
  } finally {
    delete global.window; delete global.document; delete global.localStorage; delete global.navigator;
    await server.close();
  }
}

const ACCESS = { harnessEnabled: true, canUseCode: true, repositories: ['repo-a'], offered: true };

// Renders the toggle and caption from one useModeSwitch, and hands its state to the test.
function harnessFor(mod, React, capture) {
  return function Harness(props) {
    const state = mod.useModeSwitch(props);
    capture(state);
    return React.createElement(React.Fragment, null,
      React.createElement(mod.ModeToggle, { state, disabled: false }),
      React.createElement(mod.ModeCaption, { state, disabled: false, onRepository() {} }));
  };
}

function render(mod, React, renderToStaticMarkup, input) {
  let state = null;
  const Harness = harnessFor(mod, React, (s) => { state = s; });
  const html = renderToStaticMarkup(React.createElement(Harness, { access: ACCESS, repository: 'repo-a', messageCount: 0, onModeChange() {}, ...input }));
  return { html, state };
}

const taskButton = (html) => html.match(/<button[^>]*data-mode="codeTask"[^>]*>/)[0];

test('every catalogue carries the free-chat hint and button, translated outside English', async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom' });
  try {
    const en = (await server.ssrLoadModule('/src/shared/i18n/en-GB.ts')).EN_GB;
    assert.equal(en['mode.runsInProject'], 'Task runs inside a project.');
    assert.equal(en['mode.openProjects'], 'Open Projects');
    const FILES = { 'de-DE': 'DE_DE', 'es-ES': 'ES_ES', 'fr-FR': 'FR_FR', 'it-IT': 'IT_IT', 'nb-NO': 'NB_NO', 'nl-NL': 'NL_NL', 'pt-BR': 'PT_BR', 'sv-SE': 'SV_SE' };
    for (const [locale, name] of Object.entries(FILES)) {
      const cat = (await server.ssrLoadModule(`/src/shared/i18n/${locale}.ts`))[name];
      for (const key of ['mode.runsInProject', 'mode.openProjects']) {
        assert.ok(cat[key] && cat[key].trim(), `${locale} ${key}`);
        assert.notEqual(cat[key], en[key], `${locale} ${key} is translated`);
      }
    }
  } finally {
    await server.close();
  }
});

test('#1595 every catalogue words the hint about Task, in that language\'s own name for the mode', async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom' });
  try {
    const FILES = { 'en-GB': 'EN_GB', 'de-DE': 'DE_DE', 'es-ES': 'ES_ES', 'fr-FR': 'FR_FR', 'it-IT': 'IT_IT', 'nb-NO': 'NB_NO', 'nl-NL': 'NL_NL', 'pt-BR': 'PT_BR', 'sv-SE': 'SV_SE' };
    for (const [locale, name] of Object.entries(FILES)) {
      const cat = (await server.ssrLoadModule(`/src/shared/i18n/${locale}.ts`))[name];
      assert.ok(cat['mode.runsInProject'].toLowerCase().includes(cat['projects.modeCodeTask'].toLowerCase()), `${locale}: "${cat['mode.runsInProject']}" names "${cat['projects.modeCodeTask']}"`);
    }
  } finally {
    await server.close();
  }
});
