'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function mountRemoteDesktop(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { RemoteDesktop } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const h = d.React.createElement;
  await d.mount(h(RemoteDesktop, null));
  await d.settle();
}

test('PR D: RemoteDesktop shows honest flag-off state when browser executor is disabled', async () => {
  await withDom(server, {
    hash: '#/agents',
    handler: (rel) => {
      if (rel === '/api/agents/browser/sessions') return { enabled: false, sessions: [] };
      return {};
    },
  }, async (d) => {
    await mountRemoteDesktop(d);
    await d.waitFor(() => d.q('[data-remote-browser-off]'), { what: 'flag-off state' });
  });
});

test('PR D: RemoteDesktop renders empty state, starts session, sends takeover click, and tears down via DELETE', async () => {
  let sessions = [];
  await withDom(server, {
    hash: '#/agents',
    handler: (rel, method, body) => {
      if (rel === '/api/agents/browser/sessions' && method === 'POST') {
        const s = { id: 'bs_1', url: 'https://example.com/', title: 'Synthetic Page', status: 'active', click_count: 0 };
        sessions = [s];
        return new Response(JSON.stringify({ session: s }), { status: 201, headers: { 'content-type': 'application/json' } });
      }
      if (rel === '/api/agents/browser/sessions') return { enabled: true, sessions };
      if (rel === '/api/agents/browser/sessions/bs_1/action' && method === 'POST') {
        sessions = sessions.map((s) => (s.id === 'bs_1' ? { ...s, click_count: (s.click_count || 0) + (body && body.kind === 'click' ? 1 : 0) } : s));
        return { session: sessions[0] };
      }
      if (rel === '/api/agents/browser/sessions/bs_1' && method === 'DELETE') {
        sessions = [];
        return { deleted: true };
      }
      return {};
    },
  }, async (d) => {
    await mountRemoteDesktop(d);
    await d.waitFor(() => d.q('[data-remote-browser-empty]'), { what: 'empty state' });

    await d.click(d.q('[data-remote-browser-start]'));
    await d.waitFor(() => d.q('[data-remote-browser-frame]'), { what: 'active frame' });
    assert.equal(d.q('[data-remote-browser-clicks]').textContent.trim(), '0');

    await d.click(d.q('[data-remote-browser-click]'));
    await d.waitFor(() => d.q('[data-remote-browser-clicks]')?.textContent.trim() === '1', { what: 'takeover click incremented' });

    await d.click(d.q('[data-remote-browser-end]'));
    await d.waitFor(() => d.q('[data-remote-browser-empty]'), { what: 'empty state after DELETE teardown' });
  });
});
