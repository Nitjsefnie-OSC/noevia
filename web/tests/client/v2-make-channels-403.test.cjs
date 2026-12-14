const test = require('node:test');
const assert = require('node:assert/strict');
const { createServer } = require('./vite-ssr-server.cjs');
const { JSDOM } = require('jsdom');
const React = require('react');
const { createRoot } = require('react-dom/client');
const { act } = React;

let server;
test.before(async () => {
  server = await createServer({
    root: process.cwd(),
    server: { middlewareMode: true, hmr: false },
    appType: 'custom',
    logLevel: 'silent',
  });
});
test.after(async () => {
  await server?.close();
});

test('Make hides the Channels section when GET /api/channels returns 403 (member without Agents access)', async () => {
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: 'http://localhost/' });
  const prev = {
    window: global.window,
    document: global.document,
    HTMLElement: global.HTMLElement,
    Node: global.Node,
    fetch: global.fetch,
    navigator: global.navigator,
    actEnv: global.IS_REACT_ACT_ENVIRONMENT,
  };
  global.IS_REACT_ACT_ENVIRONMENT = true;
  global.window = dom.window;
  global.document = dom.window.document;
  global.HTMLElement = dom.window.HTMLElement;
  global.Node = dom.window.Node;
  Object.defineProperty(global, 'navigator', { value: dom.window.navigator, configurable: true });
  global.fetch = async (url) => {
    if (String(url).includes('/api/channels')) {
      return { ok: false, status: 403, json: async () => ({ error: 'forbidden' }), headers: new Headers() };
    }
    return { ok: true, status: 200, json: async () => ({}), headers: new Headers() };
  };

  try {
    const { MakeSurface } = await server.ssrLoadModule('/src/v2/surfaces/Make.tsx');
    const rootEl = dom.window.document.getElementById('root');
    const root = createRoot(rootEl);

    await act(async () => {
      root.render(React.createElement(MakeSurface, {
        projects: [],
        chats: [],
        onOpenChat: () => {},
        onOpenProject: () => {},
        onCreateChat: () => {},
        onCreateProject: () => {},
      }));
      await new Promise((r) => setTimeout(r, 30));
    });

    assert.equal(rootEl.querySelector('[data-make-channels]'), null, 'Channels section must not render on 403');
    assert.equal(rootEl.querySelector('[data-channel-input]'), null, 'Channel input must not render on 403');

    await act(async () => { root.unmount(); });
  } finally {
    global.IS_REACT_ACT_ENVIRONMENT = prev.actEnv;
    global.window = prev.window;
    global.document = prev.document;
    global.HTMLElement = prev.HTMLElement;
    global.Node = prev.Node;
    global.fetch = prev.fetch;
    if (prev.navigator !== undefined) Object.defineProperty(global, 'navigator', { value: prev.navigator, configurable: true });
    dom.window.close();
  }
});
