'use strict';
// The workspace switcher (owner order 2026-12-09, spec §8): the Noevia | Hermes | n8n strip at the top of the shell, and the apps it opens on
// same-origin subpaths. A tab shows only while its subpath answers a health check through the person's own session; with no app up there is no strip.
// Pure rules are checked on src/v2/data/workspaces.ts, the strip itself in jsdom (v2-dom-harness.cjs). Synthetic only; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const load = () => server.ssrLoadModule('/src/v2/data/workspaces.ts');
const res = (status, extra = {}) => ({ ok: status >= 200 && status < 300, status, redirected: false, url: '', ...extra });
const ALL_UP = { noevia: true, hermes: true, 'novies-place': true, n8n: false };
const ALL_UP_LEGACY = { noevia: true, hermes: true, 'novies-place': false, n8n: true };

test('the workspaces are same-origin subpaths: no scheme, no host, no port, and Novie\'s Place owns slot 3 ahead of n8n', async () => {
  const W = await load();
  assert.deepEqual(
    W.WORKSPACES.map((w) => [w.id, w.path, w.key]),
    [
      ['noevia', '/', '1'],
      ['hermes', '/app/hermes/', '2'],
      ['novies-place', '/app/novies-place/', '3'],
      ['n8n', '/app/n8n/', '3'],
    ],
  );
  for (const w of W.WORKSPACES) assert.match(w.path, /^\/[a-z0-9/-]*$/, `${w.id} must be a plain absolute path`);
  assert.equal(W.WORKSPACES.find((w) => w.id === 'novies-place').sandboxed, true);
  assert.equal(W.WORKSPACES.find((w) => w.id === 'hermes').sandboxed, undefined);
});

test('a health check is up only on a 2xx answer that stays on the app\'s own subpath', async () => {
  const W = await load();
  const hermes = W.WORKSPACES.find((w) => w.id === 'hermes');
  const seen = [];
  const answer = (r) => async (url, init) => { seen.push({ url, init }); return typeof r === 'function' ? r() : r; };
  assert.equal(await W.probeWorkspace(hermes, answer(res(200)), 500), true);
  assert.equal(seen[0].url, '/app/hermes/');
  assert.equal(seen[0].init.credentials, 'same-origin', 'the person\'s own Noevia session goes with it');
  assert.equal(await W.probeWorkspace(hermes, answer(res(404)), 500), false, 'not mounted');
  assert.equal(await W.probeWorkspace(hermes, answer(res(502)), 500), false, 'the app behind it is down');
  assert.equal(await W.probeWorkspace(hermes, answer(res(401)), 500), false, 'not signed in to it');
  assert.equal(await W.probeWorkspace(hermes, answer(res(200, { redirected: true, url: 'http://localhost/' })), 500), false, 'redirected out to Noevia\'s own page');
  assert.equal(await W.probeWorkspace(hermes, answer(res(200, { redirected: true, url: 'http://localhost/app/hermes/login' })), 500), true, 'a redirect inside the subpath is still the app');
  assert.equal(await W.probeWorkspace(hermes, async () => { throw new TypeError('network'); }, 500), false, 'a dropped connection is down, never thrown');
});

test('a gateway that answers an app\'s subpath with Noevia\'s own page is not serving the app', async () => {
  const W = await load();
  const hermes = W.WORKSPACES.find((w) => w.id === 'hermes');
  const page = (html, headers = {}) => ({ ...res(200), headers: { get: (k) => headers[k.toLowerCase()] ?? null }, text: async () => html });
  const spa = `<!doctype html><meta name="noevia-shell" content="v2"><div id="root"></div>`;
  assert.equal(await W.probeWorkspace(hermes, async () => page(spa), 500), false, 'a 200 rewrite to the Noevia page, no redirect');
  assert.equal(await W.probeWorkspace(hermes, async () => page('<!doctype html><title>Hermes</title>'), 500), true, 'an app page');
  assert.equal(await W.probeWorkspace(hermes, async () => page(spa, { 'x-noevia-workspace': 'hermes' }), 500), true, 'the gateway names the app');
  assert.equal(await W.probeWorkspace(hermes, async () => page('<title>x</title>', { 'x-noevia-workspace': 'n8n' }), 500), false, 'the gateway names another app');
  assert.equal(await W.probeWorkspace(hermes, async () => page('<title>x</title>', {}), 500, 'http://localhost') , true);
  assert.equal(await W.probeWorkspace(hermes, async () => ({ ...res(200, { redirected: true, url: 'https://elsewhere.example/app/hermes/' }), text: async () => '' }), 500, 'http://localhost'), false, 'same path on another origin');
});

test('a check that never answers is down after the timeout', async () => {
  const W = await load();
  const n8n = W.WORKSPACES.find((w) => w.id === 'n8n');
  const hang = (url, init) => new Promise((_, reject) => init.signal.addEventListener('abort', () => reject(new Error('aborted'))));
  const t0 = Date.now();
  assert.equal(await W.probeWorkspace(n8n, hang, 80), false);
  assert.ok(Date.now() - t0 < 2000);
});

test('probeAll asks each app once and never asks about Noevia', async () => {
  const W = await load();
  const asked = [];
  const health = await W.probeAll(async (url) => { asked.push(url); return url === '/app/n8n/' ? res(200) : res(404); }, 500);
  assert.deepEqual(asked.sort(), ['/app/hermes/', '/app/n8n/', '/app/novies-place/']);
  assert.deepEqual(health, { noevia: true, hermes: false, 'novies-place': false, n8n: true });
});

test('#3777 probeAll asks only the apps it is told are offered; none offered means no request at all', async () => {
  const W = await load();
  const asked = [];
  const fetcher = async (url) => { asked.push(url); return res(200); };
  const onlyN8n = await W.probeAll(fetcher, 500, ['n8n']);
  assert.deepEqual(asked, ['/app/n8n/']);
  assert.deepEqual(onlyN8n, { noevia: true, hermes: false, 'novies-place': false, n8n: true });
  asked.length = 0;
  const none = await W.probeAll(fetcher, 500, []);
  assert.deepEqual(asked, [], 'nothing offered, nothing asked');
  assert.deepEqual(none, W.NO_APPS_UP);
});

test('#3777 an app is offered only when the server flag for it is on', async () => {
  const W = await load();
  assert.deepEqual(W.offeredWorkspaces({}), []);
  assert.deepEqual(W.offeredWorkspaces({ workspaceN8n: true }), ['n8n']);
  assert.deepEqual(W.offeredWorkspaces({ workspaceNoviesPlace: true }), ['novies-place']);
  assert.deepEqual(W.offeredWorkspaces({ workspaceNoviesPlace: true, workspaceN8n: true }), ['novies-place'], 'novies-place wins slot 3 over n8n');
  assert.deepEqual(W.offeredWorkspaces({ workspaceHermes: true, workspaceN8n: false }), ['hermes']);
  assert.deepEqual(W.offeredWorkspaces({ workspaceHermes: 'yes' }), [], 'only a real true counts');
});

test('#3777 the health hook asks nothing until the server has said, and nothing for an empty offer', async () => {
  await withDom(server, {}, async (d) => {
    const { useWorkspaceHealth } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
    const seen = [];
    const probe = async (offered) => { seen.push(offered); return { noevia: true, hermes: false, n8n: true }; };
    function Probe({ offered }) { const { health, settled } = useWorkspaceHealth(probe, offered); return d.React.createElement('p', { id: 'h' }, `${settled}:${health.n8n}`); }
    await d.mount(d.React.createElement(Probe, { offered: null }));
    assert.equal(seen.length, 0, 'unknown offer: no request');
    assert.equal(d.q('#h').textContent, 'false:false');
    await d.mount(d.React.createElement(Probe, { offered: [] }));
    await d.waitFor(() => d.q('#h').textContent === 'true:false', { what: 'settled with no apps' });
    assert.equal(seen.length, 0, 'empty offer: no request');
    await d.mount(d.React.createElement(Probe, { offered: ['n8n'] }));
    await d.waitFor(() => d.q('#h').textContent === 'true:true', { what: 'the offered app answered' });
    assert.deepEqual(seen, [['n8n']]);
  });
});

test('tabs: none with no app up; Noevia plus only the apps that answered otherwise', async () => {
  const W = await load();
  assert.deepEqual(W.visibleWorkspaces(W.NO_APPS_UP), []);
  assert.deepEqual(W.visibleWorkspaces({ noevia: true, hermes: true, n8n: false }).map((w) => w.id), ['noevia', 'hermes']);
  assert.deepEqual(W.visibleWorkspaces({ noevia: true, hermes: false, n8n: true }).map((w) => w.id), ['noevia', 'n8n']);
  assert.deepEqual(W.visibleWorkspaces(ALL_UP).map((w) => w.id), ['noevia', 'hermes', 'novies-place']);
  assert.deepEqual(W.visibleWorkspaces(ALL_UP_LEGACY).map((w) => w.id), ['noevia', 'hermes', 'n8n']);
  assert.deepEqual(W.visibleWorkspaces({ noevia: true, hermes: true, 'novies-place': true, n8n: true }).map((w) => w.id), ['noevia', 'hermes', 'novies-place'], 'both never appear together in slot 3');
});

test('addresses: #/workspace/<app> names an app; anything else, and an unknown name, names none', async () => {
  const W = await load();
  assert.equal(W.workspaceFromHash('#/workspace/hermes'), 'hermes');
  assert.equal(W.workspaceFromHash('#/workspace/n8n'), 'n8n');
  assert.equal(W.workspaceFromHash('#/workspace/noevia'), null);
  assert.equal(W.workspaceFromHash('#/workspace/vault'), null);
  assert.equal(W.workspaceFromHash('#/chat/abc'), null);
  assert.equal(W.workspaceFromHash(''), null);
  assert.equal(W.workspaceHash('hermes'), '#/workspace/hermes');
  assert.equal(W.isWorkspaceHash('#/workspace/anything'), true);
  assert.equal(W.isWorkspaceHash('#/workspaces'), false);
});

test('keyboard: Alt + 1/2/3 only; Ctrl, Cmd and Shift combinations are left to the browser', async () => {
  const W = await load();
  const key = (o) => W.workspaceForKey({ altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, ...o });
  assert.equal(key({ altKey: true, code: 'Digit1', key: '¡' }), 'noevia', 'Option+1 on a Mac types another character; the code is what counts');
  assert.equal(key({ altKey: true, code: 'Digit2' }), 'hermes');
  assert.equal(key({ altKey: true, key: '3' }), 'novies-place');
  assert.equal(W.workspaceForKey({ altKey: true, ctrlKey: false, metaKey: false, shiftKey: false, key: '3' }, ALL_UP_LEGACY), 'n8n', 'fallback slot 3 still responds to Alt+3 when novies-place is off');
  assert.equal(key({ altKey: true, code: 'Digit4' }), null);
  assert.equal(key({ code: 'Digit2' }), null, 'a plain digit is typing');
  assert.equal(key({ ctrlKey: true, code: 'Digit2' }), null);
  assert.equal(key({ metaKey: true, code: 'Digit2' }), null);
  assert.equal(key({ altKey: true, ctrlKey: true, code: 'Digit2' }), null, 'AltGr on Windows is Ctrl+Alt');
  assert.equal(key({ altKey: true, shiftKey: true, code: 'Digit2' }), null);
  assert.equal(key({ altKey: true, code: 'Digit2', getModifierState: (k) => k === 'AltGraph' }), null, 'AltGraph types a character');
});

async function bar(d, { health, active = 'noevia', isMobile = false }) {
  const { WorkspaceBar } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
  const picked = [];
  await d.mount(d.React.createElement(WorkspaceBar, { health, active, onPick: (id) => picked.push(id), isMobile }));
  await d.settle(30);
  return picked;
}
const tabs = (d) => d.qa('[data-workspace]').map((b) => b.getAttribute('data-workspace'));

test('the strip is absent while no app answers (the shell looks as it always did)', async () => {
  await withDom(server, {}, async (d) => {
    await bar(d, { health: { noevia: true, hermes: false, n8n: false } });
    assert.equal(d.q('[data-workspace-bar]'), null);
    assert.equal(d.text().trim(), '');
  });
});

test('the strip shows Noevia and each app that answered, marks the open one, and picking one tells the shell', async () => {
  await withDom(server, {}, async (d) => {
    const picked = await bar(d, { health: { noevia: true, hermes: true, n8n: false }, active: 'hermes' });
    assert.deepEqual(tabs(d), ['noevia', 'hermes']);
    assert.equal(d.q('[data-workspace="hermes"]').getAttribute('aria-current'), 'page');
    assert.equal(d.q('[data-workspace="noevia"]').getAttribute('aria-current'), null);
    assert.equal(d.q('nav').getAttribute('aria-label'), 'Workspaces');
    assert.match(d.q('[data-workspace="hermes"]').getAttribute('title'), /Alt\+2/);
    await d.click(d.q('[data-workspace="noevia"]'));
    assert.deepEqual(picked, ['noevia']);
  });
});

test('"Open in a new tab" is only on an open app, points at its own subpath (a sandboxed page: at its tab in Noevia), and never at a raw port', async () => {
  await withDom(server, {}, async (d) => {
    await bar(d, { health: ALL_UP, active: 'noevia' });
    assert.equal(d.q('[data-workspace-new-tab]'), null, 'Noevia itself has no second tab to open');
  });
  await withDom(server, {}, async (d) => {
    await bar(d, { health: ALL_UP, active: 'novies-place' });
    const a = d.q('[data-workspace-new-tab]');
    assert.equal(a.getAttribute('href'), '#/workspace/novies-place', 'on its own the page has no "Show more"');
    assert.equal(a.getAttribute('target'), '_blank');
    assert.match(a.getAttribute('rel'), /noopener/);
    assert.doesNotMatch(d.w.document.body.innerHTML, /:(18000|11434|18001|5678)\b/);
  });
  await withDom(server, {}, async (d) => {
    await bar(d, { health: ALL_UP, active: 'hermes' });
    assert.equal(d.q('[data-workspace-new-tab]').getAttribute('href'), '/app/hermes/');
  });
});

test('on a phone the tabs are touch-sized and the link keeps its words for screen readers', async () => {
  await withDom(server, {}, async (d) => {
    await bar(d, { health: ALL_UP, active: 'hermes', isMobile: true });
    for (const b of d.qa('[data-workspace]')) assert.match(b.className, /min-h-touch/);
    assert.match(d.q('[data-workspace-new-tab] span').className, /sr-only/);
    assert.equal(d.q('[data-workspace-new-tab] span').textContent, 'Open in a new tab');
  });
});

test('the app frame is a same-origin iframe titled for the app, no raw port, and says it is deliberately unsandboxed', async () => {
  await withDom(server, {}, async (d) => {
    const { WorkspaceFrame } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
    const W = await load();
    await d.mount(d.React.createElement(WorkspaceFrame, { workspace: W.WORKSPACES.find((w) => w.id === 'hermes') }));
    const f = d.q('iframe');
    assert.equal(f.getAttribute('src'), '/app/hermes/');
    assert.equal(f.getAttribute('title'), 'Hermes workspace');
    assert.equal(f.getAttribute('referrerpolicy'), 'same-origin');
    assert.equal(f.getAttribute('sandbox'), null, 'the apps need their own scripts and storage; isolation is the gateway\'s (own cookie path, CSP)');
    assert.doesNotMatch(f.getAttribute('src'), /:\d{4,5}/);
  });
});

test('the health hook starts with no app, asks, and shows what answered; a later answer replaces it', async () => {
  await withDom(server, {}, async (d) => {
    const { useWorkspaceHealth } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
    const answers = [{ noevia: true, hermes: true, n8n: false }, { noevia: true, hermes: false, n8n: false }];
    let calls = 0;
    const probe = async () => answers[Math.min(calls++, answers.length - 1)];
    function Probe() { const { health, settled } = useWorkspaceHealth(probe); return d.React.createElement('p', { id: 'h' }, `${settled}:${health.hermes}:${health.n8n}`); }
    await d.mount(d.React.createElement(Probe));
    await d.waitFor(() => d.q('#h').textContent === 'true:true:false', { what: 'the first answer' });
    assert.equal(calls, 1);
    // Coming back to the tab asks again straight away.
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); });
    await d.waitFor(() => d.q('#h').textContent === 'true:false:false', { what: 'the second answer' });
    assert.equal(calls, 2);
  });
});

test('two checks never overlap: coming back to the tab during one does not start another, and a slow older answer cannot land last', async () => {
  await withDom(server, {}, async (d) => {
    const { useWorkspaceHealth } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
    const pending = [];
    let calls = 0;
    const probe = () => new Promise((resolve) => { calls++; pending.push(resolve); });
    function Probe() { const { health, settled } = useWorkspaceHealth(probe); return d.React.createElement('p', { id: 'h' }, `${settled}:${health.hermes}`); }
    await d.mount(d.React.createElement(Probe));
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); });
    assert.equal(calls, 1, 'one check in flight');
    await d.act(async () => { pending[0]({ noevia: true, hermes: true, n8n: false }); });
    await d.waitFor(() => d.q('#h').textContent === 'true:true', { what: 'the answer' });
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); });
    assert.equal(calls, 2, 'a finished check allows the next');
  });
});

test('a key pressed inside the app frame reaches the shell\'s handler', async () => {
  await withDom(server, {}, async (d) => {
    const { WorkspaceFrame } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
    const W = await load();
    const seen = [];
    await d.mount(d.React.createElement(WorkspaceFrame, { workspace: W.WORKSPACES.find((w) => w.id === 'n8n'), onKey: (e) => seen.push(e.code) }));
    const f = d.q('iframe');
    // jsdom does not load the frame; give it a window of its own and fire the load the browser would.
    const inner = new d.w.EventTarget();
    Object.defineProperty(f, 'contentWindow', { value: inner });
    await d.act(async () => { f.dispatchEvent(new d.w.Event('load')); });
    inner.dispatchEvent(Object.assign(new d.w.Event('keydown'), { code: 'Digit1' }));
    assert.deepEqual(seen, ['Digit1']);
  });
});

test("Novie's Place frame is strictly sandboxed, no-referrer, skips key hook, and renders caption as plain text", async () => {
  await withDom(server, {}, async (d) => {
    const origFetch = d.w.fetch;
    global.fetch = d.w.fetch = async (url) => {
      if (url === '/app/novies-place/meta') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            state: 'ok',
            caption: '<img src=x onerror=alert(1)> Quiet morning',
            generatedAt: new Date().toISOString(),
            objectCount: 5,
            cap: 60,
            ageSeconds: 120,
          }),
        };
      }
      throw new Error('unexpected fetch: ' + url);
    };
    try {
      const { WorkspaceFrame } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
      const W = await load();
      const seen = [];
      await d.mount(d.React.createElement(WorkspaceFrame, { workspace: W.WORKSPACES.find((w) => w.id === 'novies-place'), onKey: (e) => seen.push(e.code) }));
      await d.waitFor(() => d.q('iframe'), { what: 'sandboxed iframe mounts' });
      const f = d.q('iframe');
      assert.equal(f.getAttribute('sandbox'), '', 'empty sandbox attribute only');
      assert.equal(f.getAttribute('referrerpolicy'), 'no-referrer');
      assert.equal(f.getAttribute('src'), '/app/novies-place/');
      assert.equal(d.q('[data-novies-place-caption] img'), null, 'caption HTML must not be parsed');
      assert.ok(d.q('[data-novies-place-caption]').textContent.includes('<img src=x onerror=alert(1)> Quiet morning'));
      assert.equal(d.q('[data-novies-place-stale]'), null, 'fresh snapshot has no stale badge');
    } finally {
      d.w.fetch = origFetch;
      global.fetch = origFetch;
    }
  });
});

test("Novie's Place handles stale (>7d), missing, and invalid states calmly", async () => {
  const cases = [
    {
      name: 'stale',
      body: { state: 'stale', caption: 'Older walk', generatedAt: '2026-01-01T00:00:00Z', objectCount: 2, cap: 60, ageSeconds: 9 * 86400 },
      assertFn: (d) => {
        assert.ok(d.q('iframe'), 'stale snapshot stays visible');
        assert.equal(d.q('iframe').getAttribute('sandbox'), '');
        assert.ok(d.q('[data-novies-place-stale]').textContent.includes('9 days'));
      },
    },
    {
      name: 'missing',
      body: { state: 'missing', caption: null, generatedAt: null, objectCount: null, cap: null, ageSeconds: null },
      assertFn: (d) => {
        assert.equal(d.q('iframe'), null, 'missing state shows calm card instead of iframe');
        assert.ok(d.text().includes('No snapshot yet'));
      },
    },
    {
      name: 'invalid',
      body: { state: 'invalid', caption: null, generatedAt: null, objectCount: null, cap: null, ageSeconds: null },
      assertFn: (d) => {
        assert.equal(d.q('iframe'), null, 'invalid state fails closed');
        assert.ok(d.text().includes('could not be shown safely'));
      },
    },
  ];
  for (const c of cases) {
    await withDom(server, {}, async (d) => {
      const origFetch = d.w.fetch;
      global.fetch = d.w.fetch = async () => ({ ok: true, status: 200, json: async () => c.body });
      try {
        const { WorkspaceFrame } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
        const W = await load();
        await d.mount(d.React.createElement(WorkspaceFrame, { workspace: W.WORKSPACES.find((w) => w.id === 'novies-place') }));
        await d.waitFor(() => d.q(`[data-snapshot-state="${c.name}"]`), { what: c.name });
        c.assertFn(d);
      } finally {
        d.w.fetch = origFetch;
        global.fetch = origFetch;
      }
    });
  }
});

test("Novie's Place iframe reloads when generatedAt changes", async () => {
  await withDom(server, {}, async (d) => {
    const origFetch = d.w.fetch;
    let gen = '2026-12-21T10:00:00Z';
    global.fetch = d.w.fetch = async () => ({
      ok: true,
      status: 200,
      json: async () => ({
        state: 'ok',
        caption: `Visit ${gen}`,
        generatedAt: gen,
        objectCount: 3,
        cap: 60,
        ageSeconds: 30,
      }),
    });
    try {
      const { WorkspaceFrame } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
      const W = await load();
      await d.mount(d.React.createElement(WorkspaceFrame, { workspace: W.WORKSPACES.find((w) => w.id === 'novies-place') }));
      await d.waitFor(() => d.q('iframe'), { what: 'initial iframe' });
      const firstFrame = d.q('iframe');
      assert.ok(d.q('[data-novies-place-caption]').textContent.includes('just now'));
      gen = '2026-12-21T11:00:00Z';
      await d.act(async () => {
        Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, value: 'visible' });
        d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
      });
      await d.waitFor(() => d.q('[data-novies-place-caption]').textContent.includes('2026-12-21T11:00:00Z'), { what: 'updated meta' });
      const secondFrame = d.q('iframe');
      assert.notEqual(secondFrame, firstFrame, 'iframe must remount/reload when generatedAt changes');
      assert.equal(secondFrame.getAttribute('sandbox'), '');
    } finally {
      d.w.fetch = origFetch;
      global.fetch = origFetch;
    }
  });
});

/** Mounts Novie's Place with a stand-in for its meta answer; `asked` collects every address fetched. */
async function withNovie(first, run) {
  await withDom(server, {}, async (d) => {
    const origFetch = d.w.fetch;
    const place = { meta: { state: 'ok', caption: 'Walk', generatedAt: '2026-12-21T10:00:00Z', ageSeconds: 30, snapshot: 'aaaaaaaaaaaaaaaa', parts: 1, hiddenBytes: 0, stylesDropped: 0, covered: 0, ...first }, asked: [] };
    global.fetch = d.w.fetch = async (url) => { place.asked.push(String(url)); return { ok: true, status: 200, json: async () => place.meta }; };
    place.recheck = async () => {
      await d.act(async () => {
        Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, value: 'visible' });
        d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
      });
    };
    try {
      const { WorkspaceFrame } = await d.ssr('/src/v2/shell/WorkspaceBar.tsx');
      const W = await load();
      await d.mount(d.React.createElement(WorkspaceFrame, { workspace: W.WORKSPACES.find((w) => w.id === 'novies-place') }));
      await d.waitFor(() => d.q('iframe'), { what: 'frame' });
      await run(d, place);
    } finally {
      d.w.fetch = origFetch;
      global.fetch = origFetch;
    }
  });
}

test("Novie's Place shows a one-part page without a button, and says nothing when nothing is left out", async () => {
  await withNovie({}, async (d) => {
    assert.equal(d.q('iframe').getAttribute('src'), '/app/novies-place/');
    assert.equal(d.q('[data-novies-place-parts]'), null);
    assert.equal(d.q('[data-novies-place-notes]'), null);
  });
});

test("Novie's Place loads one more part per press, from the shell, and starts over on a new page", async () => {
  await withNovie({ parts: 3 }, async (d, place) => {
    const src = () => d.q('iframe').getAttribute('src');
    assert.equal(src(), '/app/novies-place/');
    assert.ok(d.q('[data-novies-place-parts]').textContent.includes('Part 1 of 3'));
    const first = d.q('iframe');
    await d.click(d.q('[data-novies-place-more]'));
    assert.equal(src(), '/app/novies-place/?parts=2#part-2');
    assert.notEqual(d.q('iframe'), first, 'a new frame, so the Back button gets no extra step');
    assert.equal(d.q('iframe').getAttribute('sandbox'), '');
    await place.recheck();
    assert.equal(src(), '/app/novies-place/?parts=2#part-2', 'a recheck of the same page keeps the place');
    await d.click(d.q('[data-novies-place-more]'));
    assert.equal(src(), '/app/novies-place/?parts=3#part-3');
    assert.equal(d.q('[data-novies-place-more]'), null, 'nothing more to show');
    assert.ok(d.q('[data-novies-place-parts]').textContent.includes('All 3 parts are shown'));
    place.meta = { ...place.meta, snapshot: 'bbbbbbbbbbbbbbbb', parts: 5 };
    await place.recheck();
    await d.waitFor(() => src() === '/app/novies-place/', { what: 'first part of the new page' });
    assert.ok(d.q('[data-novies-place-parts]').textContent.includes('Part 1 of 5'));
  });
});

test("Novie's Place says what is not shown", async () => {
  await withNovie({ hiddenBytes: 2500, stylesDropped: 2 }, async (d) => {
    const notes = d.q('[data-novies-place-notes]').textContent;
    assert.ok(notes.includes('Not shown: 3 KB of scripts or frames'), notes);
    assert.ok(notes.includes('Styles not applied: 2'), notes);
    assert.equal(d.q('[data-novies-place-covered]'), null);
  });
});

test("Novie's Place asks for covered text only after the tap, only for that page, and can cover it again", async () => {
  await withNovie({ covered: 2, parts: 2 }, async (d, place) => {
    const src = () => d.q('iframe').getAttribute('src');
    assert.ok(d.q('[data-novies-place-notes]').textContent.includes('Covered, may be passwords or keys: 2'));
    assert.equal(d.q('[data-novies-place-covered]').textContent, 'Show covered text');
    await d.click(d.q('[data-novies-place-more]'));
    assert.ok(place.asked.every((u) => !u.includes('show=')) && !src().includes('show='), 'nothing asks before the tap');
    await d.click(d.q('[data-novies-place-covered]'));
    assert.equal(src(), '/app/novies-place/?parts=2&show=aaaaaaaaaaaaaaaa#part-2', 'the place is kept');
    await d.waitFor(() => place.asked.at(-1) === '/app/novies-place/meta?show=aaaaaaaaaaaaaaaa', { what: 'caption asked for as well' });
    assert.equal(d.q('[data-novies-place-covered]').textContent, 'Cover again');
    await d.click(d.q('[data-novies-place-covered]'));
    assert.equal(src(), '/app/novies-place/?parts=2#part-2');
    await d.click(d.q('[data-novies-place-covered]'));
    place.meta = { ...place.meta, snapshot: 'cccccccccccccccc' };
    await place.recheck();
    await d.waitFor(() => src() === '/app/novies-place/', { what: 'new page starts covered' });
    assert.equal(d.q('[data-novies-place-covered]').textContent, 'Show covered text');
  });
});

test("Novie's Place keeps a long caption whole behind a press", async () => {
  const caption = `${'low mist and a pale shell '.repeat(40)}END`;
  await withNovie({ caption }, async (d) => {
    const b = d.q('[data-novies-place-caption-toggle]');
    assert.equal(b.getAttribute('aria-expanded'), 'false');
    assert.ok(b.textContent.endsWith('END'), 'shortened on screen only');
    await d.click(b);
    assert.equal(d.q('[data-novies-place-caption-toggle]').getAttribute('aria-expanded'), 'true');
  });
});
