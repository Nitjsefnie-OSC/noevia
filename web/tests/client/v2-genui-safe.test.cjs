// The renderer keeps its state by card id. An id such as "constructor" or "__proto__" must never reach into an object's
// prototype (it would make a card look answered, or lose a form value). And a chart must never be drawn with NaN.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { loadModule } = require('./genui-schema-loader.cjs');

const { dict, withKey, finiteOr, chartRange, scaleY, MAX_ABS } = loadModule('safe.ts');
const ROOT = path.resolve(__dirname, '../..');

test('a dict has no prototype: looking up a property every object has finds nothing', () => {
  const d = dict();
  for (const k of ['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf', 'prototype', 'isPrototypeOf']) assert.equal(d[k], undefined, k);
  assert.equal(Object.getPrototypeOf(d), null);
  const plain = {};
  assert.ok(plain['constructor'], 'the plain object this replaces would have said yes');
});
test('withKey copies without touching the original, and a "__proto__" key stays an ordinary own key', () => {
  const a = dict([['x', 1]]);
  const b = withKey(a, '__proto__', 2);
  assert.equal(Object.getPrototypeOf(b), null);
  assert.equal(b['__proto__'], 2);
  assert.deepEqual(Object.keys(b).sort(), ['__proto__', 'x']);
  assert.equal(a['__proto__'], undefined);
  assert.equal(Object.keys(a).length, 1);
  assert.equal(withKey(dict(), 'constructor', 'v')['constructor'], 'v');
});
test('finiteOr and the chart axis: nothing but finite numbers comes out, whatever goes in', () => {
  for (const bad of [NaN, Infinity, -Infinity, undefined, null, '3', {}]) assert.equal(finiteOr(bad), 0);
  assert.equal(finiteOr(NaN, 7), 7);
  assert.equal(finiteOr(1e300), MAX_ABS);
  assert.equal(finiteOr(-1e300), -MAX_ABS);
  const inputs = [[], [0], [5], [-5], [NaN], [Infinity, -Infinity], [1e300, -1e300], [3, NaN, 5], [1e15, -1e15], [0.0000001], [-0.5, -0.25]];
  for (const vals of inputs) {
    const { lo, hi } = chartRange(vals);
    assert.ok(Number.isFinite(lo) && Number.isFinite(hi) && hi > lo, JSON.stringify(vals));
    for (const v of [...vals, 0, NaN, Infinity, -Infinity, 1e300]) {
      const y = scaleY(v, lo, hi, 12, 172);
      assert.ok(Number.isFinite(y) && y >= 12 && y <= 184, `${v} -> ${y}`);
    }
  }
  assert.ok(Number.isFinite(scaleY(1, 5, 5, 0, 100)), 'a flat axis');
});

// The renderer is tested by RENDERING cards (server-side render, plain Node), not by searching its source text.
async function withSsr(run) {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({
    configFile: false,
    root: ROOT,
    server: { middlewareMode: true },
    appType: 'custom',
    plugins: [(await import('@vitejs/plugin-react')).default()],
  });
  global.window = { matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }), addEventListener() {}, removeEventListener() {} };
  global.document = { documentElement: { dataset: {} } };
  global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  global.navigator = { language: 'en-GB', languages: ['en-GB'], clipboard: { writeText: () => Promise.resolve() } };
  try {
    await run(server);
  } finally {
    delete global.window; delete global.document; delete global.localStorage; delete global.navigator;
    await server.close();
  }
}

test('a card whose ids are named like Object.prototype properties is refused and shows the plain-text fallback; the renderer never crashes', async () => {
  await withSsr(async (server) => {
    const React = require('react');
    const { renderToStaticMarkup } = require('react-dom/server');
    const { GenUi } = await server.ssrLoadModule('/src/v2/genui/Renderer.tsx');
    const { RESERVED_IDS, validateSpec } = await server.ssrLoadModule('/src/v2/genui/schema.ts');
    assert.ok(RESERVED_IDS.includes('constructor') && RESERVED_IDS.includes('__proto__'));
    const html = (spec) => renderToStaticMarkup(React.createElement(GenUi, { uiId: 'ui1', spec, fallback: 'PLAIN FALLBACK TEXT' }));
    const options = (a, b) => [{ id: a, label: 'Red SENTINEL' }, { id: b, label: 'Blue SENTINEL' }];
    const cards = (id) => [
      { v: 1, root: { type: 'choices', id, mode: 'single', prompt: 'Pick SENTINEL', options: options('a', 'b') } },
      { v: 1, root: { type: 'choices', id: 'ok', mode: 'multi', prompt: 'Pick SENTINEL', options: options(id, 'b') } },
      { v: 1, root: { type: 'confirm', id, question: 'Go on SENTINEL?' } },
      { v: 1, root: { type: 'form', id: 'f', title: 'Details SENTINEL', fields: [{ id, kind: 'text', label: 'Name SENTINEL' }] } },
      { v: 1, root: { type: 'form', id, title: 'Details SENTINEL', fields: [{ id: 'n', kind: 'text', label: 'Name SENTINEL' }] } },
      { v: 1, nodes: [{ type: 'confirm', id: 'one', question: 'First SENTINEL?' }, { type: 'confirm', id, question: 'Second SENTINEL?' }] },
    ];
    for (const id of RESERVED_IDS) {
      for (const spec of cards(id)) {
        assert.equal(validateSpec(spec).ok, false, `${id} was accepted by the validator`);
        const out = html(spec); // must not throw
        assert.match(out, /PLAIN FALLBACK TEXT/, id);
        assert.doesNotMatch(out, /SENTINEL/, `${id}: the card must not be drawn`);
        assert.doesNotMatch(out, /data-genui="ui1"/, id);
      }
    }
    // no fallback and a refused card draws nothing, and does not throw either
    assert.equal(renderToStaticMarkup(React.createElement(GenUi, { uiId: 'ui1', spec: cards('constructor')[0] })), '');
    assert.equal(renderToStaticMarkup(React.createElement(GenUi, { uiId: 'ui1', spec: { v: 1, root: { type: 'confirm', id: '__proto__', question: 'x' } }, fallback: undefined })), '');
  });
});

test('a card whose ids only LOOK like prototype names renders normally: open, nothing locked, nothing answered', async () => {
  await withSsr(async (server) => {
    const React = require('react');
    const { renderToStaticMarkup } = require('react-dom/server');
    const { GenUi } = await server.ssrLoadModule('/src/v2/genui/Renderer.tsx');
    const html = (spec) => renderToStaticMarkup(React.createElement(GenUi, { uiId: 'ui1', spec, fallback: 'PLAIN FALLBACK TEXT' }));
    for (const id of ['constructors', 'Constructor', 'my_constructor', '_proto_', '__proto', 'proto__', 'toString2', 'toStrings', 'valueOf1', 'hasOwn', 'hasOwnProperties', 'prototypes', 'isPrototype', 'constructor.x', 'constructor:1', 'proto']) {
      const single = html({ v: 1, root: { type: 'choices', id, mode: 'single', prompt: 'Pick SENTINEL', options: [{ id: 'a', label: 'Red SENTINEL' }, { id: 'b', label: 'Blue SENTINEL' }] } });
      assert.match(single, /data-genui="ui1"/, id);
      assert.match(single, /Pick SENTINEL/, id);
      assert.match(single, /Red SENTINEL/, id);
      assert.doesNotMatch(single, /PLAIN FALLBACK TEXT/, id);
      assert.doesNotMatch(single, / disabled=""/, `${id}: a card nobody has answered must not be locked`);
      assert.doesNotMatch(single, /data-genui-(?:status|fold)/, `${id}: and must not say that it was answered`);
      const multi = html({ v: 1, root: { type: 'choices', id: 'c', mode: 'multi', options: [{ id, label: 'Red SENTINEL' }, { id: 'b', label: 'Blue SENTINEL' }] } });
      assert.match(multi, /Red SENTINEL/, id);
      assert.doesNotMatch(multi, /checked=""/, `${id}: no option may start out ticked`);
      const confirm = html({ v: 1, root: { type: 'confirm', id, question: 'Go on SENTINEL?' } });
      assert.match(confirm, /data-testid="genui-confirm"/, id);
      assert.match(confirm, /Go on SENTINEL\?/, id);
      assert.match(confirm, /<button/, id);
      assert.doesNotMatch(confirm, /data-genui-(?:status|fold)/, `${id}: a question nobody answered must not read as answered`);
      const form = html({ v: 1, root: { type: 'form', id: 'f', fields: [{ id, kind: 'text', label: 'Name SENTINEL' }, { id: 'ok', kind: 'checkbox', label: 'Tick SENTINEL' }] } });
      assert.match(form, /Name SENTINEL/, id);
      assert.doesNotMatch(form, / disabled=""/, `${id}: an unanswered form is open`);
      assert.doesNotMatch(form, /data-genui-(?:status|fold)/, id);
    }
    // two cards in one message, the second with a name that looks like a prototype name: both open
    const two = html({ v: 1, nodes: [{ type: 'confirm', id: 'one', question: 'First SENTINEL?' }, { type: 'confirm', id: 'constructors', question: 'Second SENTINEL?' }] });
    assert.match(two, /First SENTINEL/); assert.match(two, /Second SENTINEL/);
    assert.equal((two.match(/<button/g) || []).length, 4);
    assert.doesNotMatch(two, /data-genui-(?:status|fold)/);
    // labels and values may say anything, even "constructor": text is not an id
    const words = html({ v: 1, root: { type: 'keyvalue', rows: [{ key: 'constructor', value: '__proto__' }, { key: 'toString', value: 'valueOf' }] } });
    assert.match(words, /constructor/); assert.match(words, /__proto__/);
  });
});
