'use strict';
// #4046: MarkdownPreview must render plain bracketed text ([INFO], [TODO], [QA], ![not an image],
// footnote-like refs [1] / [^1]) verbatim without corrupting them into "INFO (INFO)", while
// keeping real links, nested-paren URLs, unsafe-link fallback, images, and code spans working.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function render(d, text, props = {}) {
  const { MarkdownPreview } = await d.ssr('/src/shared/markdown-preview.tsx');
  await d.mount(d.React.createElement(MarkdownPreview, { text, ...props }));
}

test('#4046: plain bracketed text, image-like text, and footnote refs render verbatim', async () => {
  await withDom(server, { handler: () => undefined }, async (d) => {
    await render(d, [
      '[INFO]',
      '',
      '[TODO] ship fix',
      '',
      '[QA-L48-PROJ-OK]',
      '',
      '[QA-HELPER] Hello, synthetic world.',
      '',
      '![not an image]',
      '',
      'See note [1] and [^2] or [ref][id] for details.',
    ].join('\n'));
    const ps = d.qa('p').map((el) => el.textContent);
    assert.deepEqual(ps, [
      '[INFO]',
      '[TODO] ship fix',
      '[QA-L48-PROJ-OK]',
      '[QA-HELPER] Hello, synthetic world.',
      '![not an image]',
      'See note [1] and [^2] or [ref][id] for details.',
    ]);
    assert.equal(d.qa('a').length, 0, 'plain brackets produce no links');
    assert.equal(d.qa('img').length, 0, 'plain ![text] produces no images');
  });
});

test('#4046: real links, nested-paren URLs, unsafe schemes, images, and code spans remain intact', async () => {
  await withDom(server, { handler: () => undefined }, async (d) => {
    await render(d, [
      '[INFO] Read [Docs](https://example.com/docs) and [Wiki](https://en.wikipedia.org/wiki/Foo_(bar)).',
      '',
      'Unsafe [click](javascript:alert(1)) stays plain.',
      '',
      'Inline code `[INFO]` and `[Docs](https://example.com)` stay code.',
      '',
      '![Diagram](data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==)',
    ].join('\n'));

    const links = d.qa('a');
    assert.equal(links.length, 2);
    assert.equal(links[0].textContent, 'Docs');
    assert.equal(links[0].getAttribute('href'), 'https://example.com/docs');
    assert.equal(links[1].textContent, 'Wiki');
    assert.equal(links[1].getAttribute('href'), 'https://en.wikipedia.org/wiki/Foo_(bar)');

    const ps = d.qa('p').map((el) => el.textContent);
    assert.equal(ps[0], '[INFO] Read Docs and Wiki.');
    assert.equal(ps[1], 'Unsafe click (javascript:alert(1)) stays plain.');

    const codes = d.qa('code').map((el) => el.textContent);
    assert.deepEqual(codes, ['[INFO]', '[Docs](https://example.com)']);
    assert.ok(d.q('img[alt="Diagram"]'), 'real image branch still renders <img>');
  });
});
