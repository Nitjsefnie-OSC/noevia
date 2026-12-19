'use strict';
// Settings > Service tokens: unit tests for validation rules + jsdom component tests for render,
// create (including owner-scope rule and show-once secret lifecycle), revoke confirm dialog,
// CSRF header propagation, and member hiding.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const NOW = Date.UTC(2026, 11, 12, 18, 0, 0);
const DAY = 86400000;

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function seedTokens() {
  return [
    {
      id: '11111111111111111111111111111111',
      label: 'qa-n8n',
      scopes: ['agent', 'chat'],
      ownerClass: false,
      createdAt: NOW - 10 * DAY,
      lastUsedAt: NOW - 3600000,
      expiresAt: NOW + 80 * DAY,
    },
    {
      id: '22222222222222222222222222222222',
      label: 'qa-hermes',
      scopes: ['inference:local', 'inference:owner'],
      ownerClass: true,
      createdAt: NOW - 2 * DAY,
      lastUsedAt: NOW - 600000,
      expiresAt: NOW + 88 * DAY,
    },
  ];
}

test('service-tokens model validates labels, scopes, owner rule, days, duplicates and limit', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/service-tokens-model.ts');

  assert.equal(m.isValidLabel('hermes-1'), true);
  assert.equal(m.isValidLabel('a'.repeat(32)), true);
  assert.equal(m.isValidLabel(''), false);
  assert.equal(m.isValidLabel('Upper'), false);
  assert.equal(m.isValidLabel('under_score'), false);
  assert.equal(m.isValidLabel('a b'), false);
  assert.equal(m.isValidLabel('a'.repeat(33)), false);

  assert.equal(m.ownerScopeSatisfied(['chat']), true);
  assert.equal(m.ownerScopeSatisfied(['inference:owner']), false);
  assert.equal(m.ownerScopeSatisfied(['chat', 'inference:owner']), false);
  assert.equal(m.ownerScopeSatisfied(['inference:swap', 'inference:owner']), false);
  assert.equal(m.ownerScopeSatisfied(['inference', 'inference:owner']), true);
  assert.equal(m.ownerScopeSatisfied(['inference:local', 'inference:owner']), true);

  assert.equal(m.parseDays('1'), 1);
  assert.equal(m.parseDays('90'), 90);
  assert.equal(m.parseDays('0'), null);
  assert.equal(m.parseDays('91'), null);
  assert.equal(m.parseDays('-5'), null);
  assert.equal(m.parseDays('12.5'), null);
  assert.equal(m.parseDays('abc'), null);

  assert.equal(m.isOwnerToken({ scopes: ['inference:local', 'inference:owner'], ownerClass: false }), true);
  assert.equal(m.isOwnerToken({ scopes: ['inference:local'], ownerClass: true }), true);
  assert.equal(m.isOwnerToken({ scopes: ['inference:local'], ownerClass: false }), false);

  assert.deepEqual(
    m.validateCreateToken({
      rawLabel: 'bad-owner',
      selectedScopes: new Set(['inference:owner']),
      rawDays: '30',
      existingLabels: [],
    }),
    { ok: false, code: 'ownerRequiresInference' },
  );
  assert.deepEqual(
    m.validateCreateToken({
      rawLabel: 'qa-n8n',
      selectedScopes: new Set(['chat']),
      rawDays: '30',
      existingLabels: ['qa-n8n'],
    }),
    { ok: false, code: 'duplicate' },
  );
  assert.deepEqual(
    m.validateCreateToken({
      rawLabel: 'sixth',
      selectedScopes: new Set(['chat']),
      rawDays: '30',
      existingLabels: ['a', 'b', 'c', 'd', 'e'],
    }),
    { ok: false, code: 'limit' },
  );
  assert.deepEqual(
    m.validateCreateToken({
      rawLabel: ' hermes-owner ',
      selectedScopes: new Set(['inference:owner', 'inference:local']),
      rawDays: '45',
      existingLabels: ['qa-n8n'],
    }),
    { ok: true, label: 'hermes-owner', scopes: ['inference:local', 'inference:owner'], days: 45 },
  );
});

async function mountPane(d, role = 'admin') {
  const { ServiceTokensPane } = await d.ssr('/src/v2/shell/ServiceTokensPane.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const user = { id: 'u1', username: role === 'admin' ? 'qa-v2' : 'qa-member', displayName: 'QA', role, diaryEnabled: false };
  await d.mount(
    d.React.createElement(
      SessionContext.Provider,
      { value: { user, signOut: async () => {} } },
      d.React.createElement(ServiceTokensPane),
    ),
  );
  await d.settle();
}

test('admin renders existing tokens with scopes, timestamps, owner priority badge, and no secret values', async () => {
  const tokens = seedTokens();
  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens };
      return undefined;
    },
  }, async (d) => {
    await mountPane(d, 'admin');
    const rows = d.qa('[data-service-token-row]');
    assert.equal(rows.length, 2);

    const ordRow = d.q('[data-service-token-row="qa-n8n"]');
    assert.ok(ordRow);
    assert.equal(ordRow.querySelector('[data-owner-priority-badge]'), null, 'ordinary token has no owner priority badge');
    assert.ok(ordRow.textContent.includes('agent'));
    assert.ok(ordRow.textContent.includes('chat'));
    assert.ok(ordRow.textContent.includes('Created'));
    assert.ok(ordRow.textContent.includes('Expires'));
    assert.ok(ordRow.textContent.includes('Last used'));

    const ownerRow = d.q('[data-service-token-row="qa-hermes"]');
    assert.ok(ownerRow);
    const badge = ownerRow.querySelector('[data-owner-priority-badge]');
    assert.ok(badge, 'owner token shows owner priority badge');
    assert.equal(badge.textContent.trim(), 'Owner priority');
    assert.ok(ownerRow.textContent.includes('inference:local'));
    assert.ok(ownerRow.textContent.includes('inference:owner'));

    assert.ok(!d.w.document.getElementById('root').textContent.includes('nvs_'), 'list never shows token values');
  });
});

test('create enforces owner-scope rule client-side, shows explanation, sends CSRF, and shows minted token once', async () => {
  const tokens = [seedTokens()[0]];
  const seenHeaders = [];
  const SECRET = 'nvs_qa_synthetic_once_0123456789abcdef';

  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: [...tokens] };
      if (rel === '/api/admin/service-tokens' && method === 'POST') {
        const created = {
          id: '33333333333333333333333333333333',
          label: body.label,
          scopes: [...body.scopes].sort(),
          ownerClass: body.scopes.includes('inference:owner'),
          createdAt: NOW,
          lastUsedAt: NOW,
          expiresAt: NOW + body.days * DAY,
        };
        tokens.push(created);
        return json({ ...created, token: SECRET }, 201);
      }
      return undefined;
    },
  }, async (d) => {
    d.w.document.cookie = 'noevia_csrf=qa-csrf-token-123';
    const origFetch = global.fetch;
    global.fetch = async (input, init = {}) => {
      seenHeaders.push({
        url: String(input),
        method: (init.method || 'GET').toUpperCase(),
        csrf: init.headers instanceof d.w.Headers ? init.headers.get('X-CSRF-Token') : null,
      });
      return origFetch(input, init);
    };

    await mountPane(d, 'admin');

    assert.ok(
      d.w.document.getElementById('root').textContent.includes('Requests count as you: they get priority and hold the model for you. Use only for chats you start.'),
      'inference:owner explanation is displayed',
    );

    const checkboxes = d.qa('fieldset input[type="checkbox"]');
    assert.equal(checkboxes.length, 7);
    const boxFor = (scope) => d.qa('fieldset label').find((l) => l.querySelector('span.font-mono')?.textContent === scope)?.querySelector('input[type="checkbox"]');

    await d.setValue(d.q('#service-token-name'), 'qa-hermes-new');
    await d.click(boxFor('inference:owner'));

    const ruleErr = d.q('[data-owner-rule-error]');
    assert.ok(ruleErr, 'owner-scope client error shown');
    const createBtn = d.q('form button[type="submit"]');
    assert.equal(createBtn.disabled, true, 'submit disabled while owner rule broken');

    await d.act(async () => {
      d.q('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true }));
    });
    assert.equal(d.requests.filter((r) => r.method === 'POST').length, 0, 'no POST sent when owner rule broken');

    await d.click(boxFor('inference:local'));
    assert.equal(d.q('[data-owner-rule-error]'), null);
    assert.equal(createBtn.disabled, false);

    await d.setValue(d.q('#service-token-days'), '30');
    await d.click(createBtn);
    await d.settle();

    const postReq = d.requests.find((r) => r.method === 'POST' && r.url === '/api/admin/service-tokens');
    assert.ok(postReq, 'POST /api/admin/service-tokens sent');
    assert.deepEqual(postReq.body, {
      label: 'qa-hermes-new',
      scopes: ['inference:local', 'inference:owner'],
      days: 30,
    });
    const postHeader = seenHeaders.find((h) => h.method === 'POST' && h.url.includes('/api/admin/service-tokens'));
    assert.equal(postHeader?.csrf, 'qa-csrf-token-123', 'POST sends X-CSRF-Token via shared apiFetch');

    const once = d.q('[data-service-token-once]');
    assert.ok(once, 'show-once region is rendered');
    assert.ok(once.textContent.toLowerCase().includes("you won't see this again"), 'show-once warning text');
    assert.ok(once.textContent.includes('Expires'), 'show-once expiry shown');
    assert.equal(once.querySelector('textarea').value, SECRET, 'minted token value shown in copy box');
    assert.ok(once.querySelector('[data-owner-priority-badge]'), 'owner priority badge shown on minted owner token');

    const newRow = d.q('[data-service-token-row="qa-hermes-new"]');
    assert.ok(newRow, 'refreshed list includes new token');
    assert.ok(newRow.querySelector('[data-owner-priority-badge]'));
    assert.ok(!newRow.textContent.includes(SECRET));

    const doneBtn = [...once.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Done');
    assert.ok(doneBtn);
    await d.click(doneBtn);
    assert.equal(d.q('[data-service-token-once]'), null);
    assert.ok(!d.w.document.getElementById('root').innerHTML.includes(SECRET), 'secret is gone from DOM after dismiss');
  });
});

test('revoke requires confirmation, sends DELETE with CSRF on confirm, and removes token', async () => {
  let tokens = seedTokens();
  const seenHeaders = [];

  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: [...tokens] };
      const m = /^\/api\/admin\/service-tokens\/([0-9a-f]{32})$/.exec(rel);
      if (m && method === 'DELETE') {
        tokens = tokens.filter((t) => t.id !== m[1]);
        return { ok: true };
      }
      return undefined;
    },
  }, async (d) => {
    d.w.document.cookie = 'noevia_csrf=qa-csrf-del-456';
    const origFetch = global.fetch;
    global.fetch = async (input, init = {}) => {
      seenHeaders.push({
        url: String(input),
        method: (init.method || 'GET').toUpperCase(),
        csrf: init.headers instanceof d.w.Headers ? init.headers.get('X-CSRF-Token') : null,
      });
      return origFetch(input, init);
    };

    await mountPane(d, 'admin');
    assert.equal(d.qa('[data-service-token-row]').length, 2);

    const revokeBtn = d.q('button[aria-label="Revoke service token qa-hermes"]');
    assert.ok(revokeBtn);
    await d.click(revokeBtn);
    const alertDlg = d.w.document.querySelector('[role="alertdialog"]');
    assert.ok(alertDlg, 'confirm dialog opens');
    assert.ok(alertDlg.textContent.includes('Revoke qa-hermes?'));
    const cancelBtn = [...alertDlg.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Cancel');
    await d.click(cancelBtn);
    assert.equal(d.requests.filter((r) => r.method === 'DELETE').length, 0, 'cancel sends no DELETE');

    await d.click(d.q('button[aria-label="Revoke service token qa-hermes"]'));
    const confirmDlg = d.w.document.querySelector('[role="alertdialog"]');
    const confirmBtn = [...confirmDlg.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Revoke token');
    assert.ok(confirmBtn);
    await d.click(confirmBtn);
    await d.settle();

    const delHeader = seenHeaders.find((h) => h.method === 'DELETE' && h.url.includes('22222222222222222222222222222222'));
    assert.ok(delHeader, 'DELETE request sent for token id');
    assert.equal(delHeader.csrf, 'qa-csrf-del-456', 'DELETE sends X-CSRF-Token');
    assert.equal(d.q('[data-service-token-row="qa-hermes"]'), null, 'revoked token removed from list');
    assert.equal(d.qa('[data-service-token-row]').length, 1);
  });
});

test('members do not see Service tokens in Settings and direct pane renders nothing with zero API calls', async () => {
  await withDom(server, { hash: '#/settings/service-tokens',
    role: 'member',
    handler: () => json({}, 404),
  }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(),
      layoutState: useLayout(),
      onResetUi() {},
    });
    await d.mount(d.React.createElement(Host));
    await d.settle();

    const navButtons = d.qa('nav[aria-label="Settings pages"] button').map((b) => b.textContent.trim());
    assert.ok(!navButtons.includes('Service tokens'), 'the page list hides Service tokens from members');
    assert.notEqual(d.q('[data-settings-page] h1').textContent.trim(), 'Service tokens', 'falls back from admin page');
    assert.equal(d.requests.filter((r) => r.url.includes('service-tokens')).length, 0, 'no API request made');
  });

  await withDom(server, {
    role: 'member',
    handler: () => json({}, 404),
  }, async (d) => {
    await mountPane(d, 'member');
    assert.equal(d.w.document.getElementById('root').innerHTML, '', 'ServiceTokensPane renders nothing for member');
    assert.equal(d.requests.filter((r) => r.url.includes('service-tokens')).length, 0, 'member makes zero service-tokens requests');
  });
});

test('service-tokens model and pane support never-expiring tokens with warning and badge', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/service-tokens-model.ts');
  assert.equal(m.isNeverExpiring({ expiresAt: null, never: true }), true);
  assert.equal(m.isNeverExpiring({ expiresAt: null, never: false }), true);
  assert.equal(m.isNeverExpiring({ expiresAt: NOW + DAY, never: false }), false);
  assert.deepEqual(
    m.validateCreateToken({
      rawLabel: 'novie-perm',
      selectedScopes: new Set(['inference:local']),
      rawDays: '',
      neverExpires: true,
      existingLabels: [],
    }),
    { ok: true, label: 'novie-perm', scopes: ['inference:local'], days: 'never' },
  );

  const tokens = [
    {
      id: '33333333333333333333333333333333',
      label: 'qa-permanent',
      scopes: ['inference:local', 'inference:owner'],
      ownerClass: true,
      createdAt: NOW - 5 * DAY,
      lastUsedAt: NOW - 120000,
      expiresAt: null,
      never: true,
    },
  ];
  const posted = [];
  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') {
        return { tokens: [...tokens] };
      }
      if (rel === '/api/admin/service-tokens' && method === 'POST') {
        posted.push(body);
        const created = {
          id: '44444444444444444444444444444444',
          label: body.label,
          scopes: [...body.scopes].sort(),
          ownerClass: body.scopes.includes('inference:owner'),
          createdAt: NOW,
          lastUsedAt: NOW,
          expiresAt: body.days === 'never' ? null : NOW + body.days * DAY,
          never: body.days === 'never',
        };
        tokens.push(created);
        return json({ ...created, token: 'nvs_qa_never_secret_123' }, 201);
      }
      return undefined;
    },
  }, async (d) => {
    await mountPane(d, 'admin');

    // Existing never-expire token shows the Never expires badge, Never in Expires, and last-used.
    const existingRow = d.q('[data-service-token-row="qa-permanent"]');
    assert.ok(existingRow, 'never-expire row renders');
    assert.ok(existingRow.querySelector('[data-never-expires-badge]'), 'row shows Never expires badge');
    assert.ok(existingRow.textContent.includes('Never'), 'row shows Never expiry');
    assert.ok(existingRow.textContent.includes('Last used'), 'row shows Last used');

    // Checking Never expires disables days input and displays warning.
    const daysInput = d.q('#service-token-days');
    const neverBox = d.q('[data-service-token-never]');
    assert.ok(neverBox, 'Never expires checkbox renders');
    assert.equal(daysInput.disabled, false);
    assert.equal(d.q('[data-service-token-never-warning]'), null);

    await d.click(neverBox);
    assert.equal(daysInput.disabled, true, 'days input disabled when Never expires checked');
    const warning = d.q('[data-service-token-never-warning]');
    assert.ok(warning, 'warning line renders when Never expires checked');
    assert.ok(warning.textContent.includes('revoke'), 'warning mentions revocation');

    // Submitting sends days: "never" and renders once card with Never expires badge.
    await d.setValue(d.q('#service-token-name'), 'novie-agent');
    const chatBox = d.qa('fieldset label').find((l) => l.querySelector('span.font-mono')?.textContent === 'chat')?.querySelector('input[type="checkbox"]');
    assert.ok(chatBox, 'chat scope checkbox found');
    await d.click(chatBox);
    await d.click(d.q('form button[type="submit"]'));
    await d.settle();

    assert.equal(posted.length, 1);
    assert.equal(posted[0].days, 'never');
    const once = d.q('[data-service-token-once]');
    assert.ok(once, 'show-once card renders');
    assert.ok(once.querySelector('[data-never-expires-badge]'), 'show-once card marks Never expires');
    assert.equal(neverBox.checked, false, 'checkbox resets after creation');
  });
});
