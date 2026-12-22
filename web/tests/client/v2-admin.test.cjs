'use strict';
// G13 Members and G14 Features: administrator-only Settings panes. jsdom through Vite SSR with a fetch stub that
// records every request (not a real browser: no layout, no real clipboard, no real focus handling).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ME = { id: 'u1', username: 'someone', displayName: 'Someone', role: 'admin', disabled: false };
const ANA = { id: 'u2', username: 'ana', displayName: 'Ana Reyes', role: 'member', disabled: false };
const BEN = { id: 'u3', username: 'ben', displayName: 'Ben Cole', role: 'member', disabled: true };
const FEATURES = [
  { id: 'previews', name: 'previews', label: 'Previews', description: 'Show previews of files in chat.', enabled: true, source: 'admin', locked: false, env: 'PREVIEWS' },
  { id: 'deepResearch', name: 'deepResearch', label: 'Deep research', description: 'Let the assistant research for a long time.', enabled: false, source: 'default', locked: false, env: 'DR' },
  { id: 'kiwix', name: 'kiwix', label: 'Offline encyclopedia', description: 'Search an offline encyclopedia.', enabled: false, source: 'env', locked: true, env: 'KIWIX' },
  { id: 'toolRouter', name: 'toolRouter', label: 'Tool router test', description: 'Try a new way to pick tools.', enabled: false, source: 'default', locked: false, env: 'TR', experimental: true },
];

function world(over = {}) {
  const st = { users: [ME, ANA, BEN], features: FEATURES.map((f) => ({ ...f })), failUsers: false, failFeatures: false, failDelete: false, ...over };
  const handler = (rel, method, body) => {
    if (rel === '/api/admin/users' && method === 'GET') return st.failUsers ? json({ error: 'Stub: HTTP 500 /api/admin/users' }, 500) : { users: st.users };
    if (rel === '/api/admin/invitations' && method === 'POST') return { token: 'tok en/1', expiresAt: Date.now() + 86400000 };
    let m;
    if ((m = /^\/api\/admin\/users\/([^/]+)\/recovery$/.exec(rel)) && method === 'POST') return { token: `rec-${m[1]}`, expiresAt: Math.floor(Date.now() / 1000) + 3600 };
    if ((m = /^\/api\/admin\/users\/([^/]+)\/disabled$/.exec(rel)) && method === 'PUT') { st.users = st.users.map((u) => (u.id === m[1] ? { ...u, disabled: body.disabled } : u)); return { ok: true }; }
    if ((m = /^\/api\/admin\/users\/([^/]+)$/.exec(rel)) && method === 'DELETE') {
      if (st.failDelete) return json({ error: 'Delete failed: 403' }, 403);
      st.users = st.users.filter((u) => u.id !== m[1]); return { ok: true };
    }
    if (rel === '/api/admin/features' && method === 'GET') return st.failFeatures ? json({}, 500) : { features: st.features };
    if ((m = /^\/api\/admin\/features\/([^/]+)$/.exec(rel)) && method === 'PUT') {
      const f = st.features.find((x) => x.name === m[1]); f.enabled = body.enabled; return f;
    }
    return undefined;
  };
  return { st, handler };
}

const adminRequests = (requests) => requests.filter((r) => r.url.startsWith('/api/admin/'));
const pane = async ({ React, ssr, mount }, name) => { const m = await ssr('/src/v2/shell/AdminPanes.tsx'); await mount(React.createElement(m[name])); };

test('an administrator sees the people, with their roles and who is switched off', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    const t = d.text();
    assert.match(t, /Ana Reyes/); assert.match(t, /@ana/); assert.match(t, /Ben Cole/);
    assert.match(t, /Switched off/);
    assert.match(t, /You/);
    assert.ok(d.q('button[aria-label="Make a recovery link for Ana Reyes"]'));
    assert.equal(d.q('button[aria-label="Remove Someone"]'), null, 'no actions on your own row');
  });
});

test('a member gets no Members or Features pane and sends zero /api/admin requests', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    const m = await d.ssr('/src/v2/shell/AdminPanes.tsx');
    await d.mount(d.React.createElement('div', null, d.React.createElement(m.MembersPane), d.React.createElement(m.FeaturesPane)));
    await d.settle();
    assert.equal(d.text().trim(), '');
    assert.deepEqual(adminRequests(d.requests), []);
  });
});

test('the Settings dialog lists Members and Features for an administrator only, and a member never reaches them', async () => {
  const { handler } = world();
  for (const [role, shows] of [['admin', true], ['member', false]]) {
    await withDom(server, { hash: '#/settings/members', role, handler }, async (d) => {
      const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
      const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
      const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
      const Host = () => {
        const themeState = useTheme(); const layoutState = useLayout();
        // A member is asked for the Members page by name (a stale link): it must fall back, not render it.
        return d.React.createElement(SettingsPage, { themeState, layoutState, onResetUi() {} });
      };
      await d.mount(d.React.createElement(Host));
      await d.settle();
      assert.equal(Boolean(d.q('[data-settings-section="members"]')), shows);
      assert.equal(Boolean(d.q('[data-settings-page-btn="members"]')), shows);
      assert.equal(Boolean(d.q('[data-settings-page-btn="features"]')), shows, 'the group of the open page lists it');
      if (shows) assert.match(d.text(), /People with access/);
      else assert.doesNotMatch(d.text(), /People with access/);
      assert.equal(adminRequests(d.requests).length > 0, shows);
    });
  }
});

test('an invitation link is shown once with a copy button, in classic\'s address shape, and goes away on Done', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const copied = [];
    Object.defineProperty(d.w.navigator, 'clipboard', { value: { writeText: async (v) => { copied.push(v); } }, configurable: true });
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.byText('button', 'Create invitation link'));
    await d.settle();
    const post = d.requests.find((r) => r.url === '/api/admin/invitations');
    assert.deepEqual(post.body, { role: 'member' });
    const input = d.q('input[aria-label="The link"]');
    assert.ok(input, 'the link shows');
    assert.equal(input.value, 'http://localhost/?invite=tok%20en%2F1');
    assert.match(d.text(), /shown only here and only now/);
    assert.match(d.text(), /stops working after 24 hours/);
    await d.click(d.byText('button', 'Copy link'));
    assert.deepEqual(copied, ['http://localhost/?invite=tok%20en%2F1']);
    assert.match(d.text(), /Copied/);
    assert.ok(d.q('[role="dialog"] input[aria-label="The link"]'), 'the link is in a dialog (#349)');
    assert.equal(d.byText('button', 'Create invitation link').disabled, true, 'no second link while one is shown');
    await d.click(d.qa('[role="dialog"] button').find((n) => n.textContent.trim() === 'Done'));
    assert.equal(d.q('input[aria-label="The link"]'), null);
    assert.equal(d.byText('button', 'Create invitation link').disabled, false);
  });
});

test('the invitation role is the one chosen, and an administrator link is a one-off', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.byText('[role="radio"]', 'Administrator'));
    await d.click(d.byText('button', 'Create invitation link'));
    await d.settle();
    assert.deepEqual(d.requests.find((r) => r.url === '/api/admin/invitations').body, { role: 'admin' });
    assert.equal(d.q('[role="radio"][aria-checked="true"]').textContent, 'Member', 'back to Member afterwards');
  });
});

test('a recovery link names the person and uses the recovery route for that person only', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Make a recovery link for Ana Reyes"]'));
    await d.settle();
    assert.ok(d.requests.some((r) => r.method === 'POST' && r.url === '/api/admin/users/u2/recovery'));
    assert.equal(d.q('input[aria-label="The link"]').value, 'http://localhost/?recovery=rec-u2');
    assert.match(d.text(), /Recovery link for Ana Reyes/);
  });
});

test('switching a person off asks first; switching on does not; the list is read again', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Switch Ana Reyes off"]'));
    assert.equal(d.requests.some((r) => r.method === 'PUT'), false, 'nothing sent before the confirm');
    assert.match(d.text(), /Switch off Ana Reyes\?/);
    await d.click(d.byText('button', 'Cancel'));
    assert.equal(d.requests.some((r) => r.method === 'PUT'), false);
    await d.click(d.q('button[aria-label="Switch Ana Reyes off"]'));
    await d.click([...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim() === 'Switch off'));
    await d.settle();
    assert.deepEqual(d.requests.find((r) => r.method === 'PUT').body, { disabled: true });
    assert.equal(st.users.find((u) => u.id === 'u2').disabled, true);
    assert.ok(d.q('button[aria-label="Switch Ana Reyes back on"]'), 'the row now offers Switch on');
    await d.click(d.q('button[aria-label="Switch Ben Cole back on"]'));
    await d.settle();
    assert.equal(d.requests.filter((r) => r.method === 'PUT').length, 2);
    assert.equal(st.users.find((u) => u.id === 'u3').disabled, false);
  });
});

test('removing a person needs a confirm that names them and the typed username; nothing is deleted before that', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Remove Ana Reyes"]'));
    assert.match(d.text(), /Remove Ana Reyes\?/);
    assert.match(d.text(), /@ana/);
    const confirmBtn = () => [...d.w.document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Remove for good');
    assert.equal(confirmBtn().disabled, true, 'disabled until the name is typed');
    await d.click(confirmBtn());
    assert.equal(d.requests.some((r) => r.method === 'DELETE'), false);
    await d.setValue(d.q('[role="alertdialog"] input'), 'an');
    assert.equal(confirmBtn().disabled, true);
    await d.setValue(d.q('[role="alertdialog"] input'), 'ana');
    assert.equal(confirmBtn().disabled, false);
    await d.click(confirmBtn());
    await d.settle();
    const del = d.requests.find((r) => r.method === 'DELETE');
    assert.equal(del.url, '/api/admin/users/u2');
    assert.deepEqual(del.body, { username: 'ana' });
    assert.equal(st.users.some((u) => u.id === 'u2'), false);
    assert.doesNotMatch(d.text(), /Ana Reyes\s*@ana/);
    assert.match(d.text(), /Ana Reyes was removed\./);
  });
});

test('cancelling the remove confirm deletes nothing', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Remove Ben Cole"]'));
    await d.click(d.byText('button', 'Cancel'));
    await d.settle();
    assert.equal(d.requests.some((r) => r.method === 'DELETE'), false);
    assert.match(d.text(), /Ben Cole/);
  });
});

test('a failed read or a failed delete says it in plain words, never a route or a status line, and the page stays usable', async () => {
  const w1 = world({ failUsers: true });
  await withDom(server, { role: 'admin', handler: w1.handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    assert.match(d.text(), /list of people could not be loaded/i);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500|Stub/);
    assert.ok(d.byText('button', 'Create invitation link'), 'inviting is still possible');
    w1.st.failUsers = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle();
    assert.match(d.text(), /Ana Reyes/);
  });
  const w2 = world({ failDelete: true });
  await withDom(server, { role: 'admin', handler: w2.handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Remove Ana Reyes"]'));
    await d.setValue(d.q('[role="alertdialog"] input'), 'ana');
    await d.click([...d.w.document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Remove for good'));
    await d.settle();
    assert.match(d.text(), /could not be removed/i);
    assert.doesNotMatch(d.text(), /Delete failed|403/);
    assert.match(d.text(), /Ana Reyes/, 'still listed');
  });
});

test('an administrator sees the server feature switches, apart from experiments, and a switch saves through the admin route', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'FeaturesPane');
    await d.settle();
    const t = d.text();
    assert.match(t, /Server features/); assert.match(t, /Experiments/);
    assert.match(t, /Previews/); assert.match(t, /Deep research/); assert.match(t, /Tool router test/);
    assert.match(t, /cannot be changed here/, 'the locked one says so');
    assert.doesNotMatch(t, /PREVIEWS|KIWIX/, 'no setting names');
    const sw = d.q('button[role="switch"][aria-label="Deep research"]');
    assert.equal(sw.getAttribute('aria-checked'), 'false');
    assert.equal(d.q('button[role="switch"][aria-label="Offline encyclopedia"]').disabled, true);
    await d.click(sw);
    await d.settle();
    const put = d.requests.find((r) => r.method === 'PUT');
    assert.equal(put.url, '/api/admin/features/deepResearch');
    assert.deepEqual(put.body, { enabled: true });
    assert.equal(st.features.find((f) => f.name === 'deepResearch').enabled, true);
    assert.equal(d.q('button[role="switch"][aria-label="Deep research"]').getAttribute('aria-checked'), 'true');
    assert.match(t, /whole server/);
  });
});

test('a failed feature read keeps the page usable with a plain message and Try again', async () => {
  const { st, handler } = world({ failFeatures: true });
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'FeaturesPane');
    await d.settle();
    assert.match(d.text(), /could not load features|feature list could not be loaded/i);
    assert.doesNotMatch(d.text(), /\/api\/|500/);
    st.failFeatures = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle();
    assert.match(d.text(), /Deep research/);
  });
});

test('v2\'s own unfinished-features switch is labelled as this browser only and is separate from the server switches', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { AdvancedPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(AdvancedPane));
    await d.settle();
    assert.match(d.text(), /this browser only/i);
    assert.ok(d.q('button[role="switch"][aria-label="Show unfinished features in this browser"]'));
    assert.deepEqual(adminRequests(d.requests), [], 'it sends nothing to the server');
  });
});

test('whenExpires reads seconds and milliseconds and says nothing for a bad value', async () => {
  const m = await server.ssrLoadModule('/src/v2/shell/AdminPanes.tsx');
  assert.notEqual(m.whenExpires(1900000000), '');
  assert.notEqual(m.whenExpires(1900000000000), '');
  assert.equal(m.whenExpires(undefined), '');
  assert.equal(m.whenExpires(-5), '');
  assert.equal(m.memberLink('invite', 'a b', 'https://x.test'), 'https://x.test/?invite=a%20b');
});

test('plainError hides "failed: 403" status text', async () => {
  const { plainError } = await server.ssrLoadModule('/src/v2/lib/errors.ts');
  assert.equal(plainError(new Error('Delete failed: 403'), 'Fallback.'), 'Fallback.');
  assert.equal(plainError(new Error('Only an administrator can do this.'), 'Fallback.'), 'Only an administrator can do this.');
});

test('removing a person shows a revoke warning when provider revoke was not confirmed (#4110)', async () => {
  const { st, handler: base } = world();
  const handler = (rel, method, body) => {
    if (method === 'DELETE' && rel === '/api/admin/users/u2') {
      st.users = st.users.filter((u) => u.id !== 'u2');
      return { ok: true, revokeConfirmed: false, unconfirmedRevokes: ['claude', 'codex'], revokeWarning: 'raw-token-SECRET' };
    }
    return base(rel, method, body);
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await pane(d, 'MembersPane');
    await d.settle();
    await d.click(d.q('button[aria-label="Remove Ana Reyes"]'));
    await d.setValue(d.q('[role="alertdialog"] input'), 'ana');
    await d.click([...d.w.document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Remove for good'));
    await d.settle();
    const warn = d.q('[data-admin-revoke-warning]');
    assert.ok(warn, 'admin revoke warning must render');
    assert.match(warn.textContent, /Removed Ana Reyes on this device; the provider did not confirm the revoke \(claude, codex\)/);
    assert.equal(warn.textContent.includes('SECRET'), false, 'must never echo raw server strings');
  });
});
