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
    { ok: true, label: 'sixth', scopes: ['chat'], days: 30 },
  );
  assert.deepEqual(
    m.validateCreateToken({
      rawLabel: 'seventh',
      selectedScopes: new Set(['chat']),
      rawDays: '30',
      existingLabels: ['a', 'b', 'c', 'd', 'e', 'f'],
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

    const rootClone = d.w.document.getElementById('root').cloneNode(true);
    rootClone.querySelector('[data-diary-lock-note]')?.remove();
    assert.ok(!rootClone.textContent.includes('nvs_'), 'list never shows token values');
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
  assert.equal(m.isNeverExpiring({ expiresAt: null, never: false }), false);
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

test('missing, zero, null-without-never, or malformed expiresAt renders fallback rather than Never expires', async () => {
  const rawTokens = [
    {
      id: '55555555555555555555555555555555',
      label: 'missing-exp',
      scopes: ['chat'],
      ownerClass: false,
      createdAt: NOW - DAY,
      lastUsedAt: NOW - 1000,
    },
    {
      id: '66666666666666666666666666666666',
      label: 'zero-exp',
      scopes: ['chat'],
      ownerClass: false,
      createdAt: NOW - DAY,
      lastUsedAt: NOW - 1000,
      expiresAt: 0,
      never: false,
    },
    {
      id: '77777777777777777777777777777777',
      label: 'bad-exp',
      scopes: ['chat'],
      ownerClass: false,
      createdAt: NOW - DAY,
      lastUsedAt: NOW - 1000,
      expiresAt: 'not-a-timestamp',
    },
    {
      id: '88888888888888888888888888888888',
      label: 'null-not-never',
      scopes: ['chat'],
      ownerClass: false,
      createdAt: NOW - DAY,
      lastUsedAt: NOW - 1000,
      expiresAt: null,
      never: false,
    },
    {
      id: '99999999999999999999999999999999',
      label: 'true-never',
      scopes: ['chat'],
      ownerClass: false,
      createdAt: NOW - DAY,
      lastUsedAt: NOW - 1000,
      expiresAt: null,
      never: true,
    },
  ];

  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: rawTokens };
      return undefined;
    },
  }, async (d) => {
    const api = await d.ssr('/src/v2/data/service-tokens-api.ts');
    const parsed = await api.listServiceTokens();
    const byLabel = Object.fromEntries(parsed.map((t) => [t.label, t]));
    for (const label of ['missing-exp', 'zero-exp', 'bad-exp', 'null-not-never']) {
      assert.equal(byLabel[label].never, false, `${label} must not be parsed as never`);
      assert.equal(byLabel[label].expiresAt, null, `${label} normalizes malformed expiresAt to null`);
    }
    assert.equal(byLabel['true-never'].never, true);
    assert.equal(byLabel['true-never'].expiresAt, null);

    await mountPane(d, 'admin');
    for (const label of ['missing-exp', 'zero-exp', 'bad-exp', 'null-not-never']) {
      const row = d.q(`[data-service-token-row="${label}"]`);
      assert.ok(row, `${label} row renders`);
      assert.equal(row.querySelector('[data-never-expires-badge]'), null, `${label} has no Never expires badge`);
      const dds = Array.from(row.querySelectorAll('dd')).map((el) => el.textContent.trim());
      assert.equal(dds[1], '—', `${label} shows em-dash fallback for malformed expiry`);
    }
    const neverRow = d.q('[data-service-token-row="true-never"]');
    assert.ok(neverRow.querySelector('[data-never-expires-badge]'));
    assert.equal(Array.from(neverRow.querySelectorAll('dd'))[1].textContent.trim(), 'Never');
  });
});

test('ServiceTokensPane Diary bridge preset selects inference:local only for least-privilege tokens', async () => {
  const tokens = [];
  const posted = [];
  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: [...tokens] };
      if (rel === '/api/admin/service-tokens' && method === 'POST') {
        posted.push(body);
        const created = {
          id: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
          label: body.label,
          scopes: [...body.scopes].sort(),
          ownerClass: false,
          createdAt: NOW,
          lastUsedAt: NOW,
          expiresAt: body.days === 'never' ? null : NOW + body.days * DAY,
          never: body.days === 'never',
        };
        tokens.push(created);
        return json({ ...created, token: 'nvs_qa_diary_bridge_123' }, 201);
      }
      return undefined;
    },
  }, async (d) => {
    await mountPane(d, 'admin');
    const chatBox = d.qa('fieldset label').find((l) => l.querySelector('span.font-mono')?.textContent === 'chat')?.querySelector('input[type="checkbox"]');
    const localBox = d.qa('fieldset label').find((l) => l.querySelector('span.font-mono')?.textContent === 'inference:local')?.querySelector('input[type="checkbox"]');
    assert.ok(chatBox && localBox);
    await d.click(chatBox);
    assert.equal(chatBox.checked, true);

    const preset = d.q('[data-service-token-preset="diary-bridge"]');
    assert.ok(preset, 'Diary bridge preset button renders');
    await d.click(preset);
    assert.equal(chatBox.checked, false, 'preset clears broader scopes');
    assert.equal(localBox.checked, true, 'preset selects inference:local');
    assert.equal(preset.getAttribute('aria-pressed'), 'true');

    await d.setValue(d.q('#service-token-name'), 'diary-bridge');
    await d.click(d.q('[data-service-token-never]'));
    await d.click(d.q('form button[type="submit"]'));
    await d.settle();

    assert.equal(posted.length, 1);
    assert.deepEqual(posted[0], { label: 'diary-bridge', scopes: ['inference:local'], days: 'never' });
  });
});

test('HermesAppCard defaults to 30 days, supports admin-only Never expires with warning, and renders fallback for malformed expiry', async () => {
  const tokens = [
    {
      id: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
      label: 'hermes-malformed',
      scopes: ['workspace:hermes'],
      ownerClass: false,
      createdAt: NOW - DAY,
      lastUsedAt: NOW - 1000,
      expiresAt: 0,
      never: false,
    },
  ];
  const posted = [];
  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      if (rel === '/api/features' && method === 'GET') return { flags: { workspaceHermes: true } };
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: [...tokens] };
      if (rel === '/api/admin/service-tokens' && method === 'POST') {
        posted.push(body);
        const created = {
          id: `${posted.length}`.repeat(32),
          label: body.label,
          scopes: [...body.scopes],
          ownerClass: false,
          createdAt: NOW,
          lastUsedAt: NOW,
          expiresAt: body.days === 'never' ? null : NOW + body.days * DAY,
          never: body.days === 'never',
        };
        tokens.push(created);
        return json({ ...created, token: `nvs_qa_hermes_${posted.length}` }, 201);
      }
      return undefined;
    },
  }, async (d) => {
    const { HermesAppPagePane } = await d.ssr('/src/v2/shell/AccountsAiPane.tsx');
    await d.mount(d.React.createElement(HermesAppPagePane));
    await d.waitFor(() => d.q('[data-hermes-app-never]'), { what: 'HermesAppCard renders' });
    await d.settle();

    // Malformed expiry shows em-dash fallback, not Never expires.
    const malformedRow = d.q('[data-hermes-app-token="hermes-malformed"]');
    assert.ok(malformedRow);
    assert.ok(malformedRow.textContent.includes('—'), 'HermesAppCard shows fallback for malformed expiry');
    assert.ok(!malformedRow.textContent.includes('Never expires'));

    // Default state: 30-day validity text, unchecked Never expires, no warning.
    const neverBox = d.q('[data-hermes-app-never]');
    assert.equal(neverBox.checked, false);
    assert.equal(d.q('[data-hermes-app-never-warning]'), null);
    assert.ok(d.q('[data-hermes-app]').textContent.includes('30 days'));

    // Default create sends days: 30.
    await d.click(d.q('[data-hermes-app-create]'));
    await d.waitFor(() => posted.length === 1, { what: 'first Hermes app token created' });
    await d.settle();
    assert.deepEqual(posted[0], { label: 'hermes-app', scopes: ['workspace:hermes'], days: 30 });
    assert.equal(d.q('[data-hermes-app-once] [data-never-expires-badge]'), null);

    // Checking Never expires shows revocation warning and sends days: "never".
    await d.click(neverBox);
    assert.equal(neverBox.checked, true);
    const warn = d.q('[data-hermes-app-never-warning]');
    assert.ok(warn, 'warning renders when Never expires checked');
    assert.ok(warn.textContent.includes('revoke'));
    assert.ok(!d.q('[data-hermes-app]').textContent.includes('30 days'));

    await d.click(d.q('[data-hermes-app-create]'));
    await d.waitFor(() => posted.length === 2, { what: 'never-expiring Hermes app token created' });
    await d.settle();
    assert.deepEqual(posted[1], { label: 'hermes-app-2', scopes: ['workspace:hermes'], days: 'never' });
    assert.ok(d.q('[data-hermes-app-once] [data-never-expires-badge]'), 'once card shows Never expires badge');
    assert.equal(neverBox.checked, false, 'checkbox resets after creation');
    const neverTokRow = d.q('[data-hermes-app-token="hermes-app-2"]');
    assert.ok(neverTokRow && neverTokRow.textContent.includes('Never expires'));
  });

  // Member role cannot mount HermesAppCard.
  await withDom(server, {
    role: 'member',
    handler: () => json({}, 404),
  }, async (d) => {
    const { HermesAppCard } = await d.ssr('/src/v2/shell/HermesAppCard.tsx');
    const app = {
      created: null,
      failure: null,
      busy: false,
      neverExpires: false,
      setNeverExpires() {},
      ready: false,
      dismiss() {},
      create: async () => {},
      revoke: async () => {},
    };
    await d.mount(d.React.createElement(HermesAppCard, { tokens: [], failed: false, app }));
    await d.settle();
    assert.equal(d.w.document.getElementById('root').innerHTML, '', 'HermesAppCard renders nothing for members');
  });
});

test('minting the 6th token suppresses limit notice until dismissed, scrolls reveal card into view, and focuses Copy', async () => {
  const tokens = [1, 2, 3, 4, 5].map((n) => ({
    id: String(n).repeat(32),
    label: `svc-${n}`,
    scopes: ['chat'],
    ownerClass: false,
    createdAt: NOW - n * DAY,
    lastUsedAt: NOW - 1000,
    expiresAt: NOW + 30 * DAY,
  }));
  const SECRET = 'nvs_qa_sixth_once_0123456789abcdef';

  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: [...tokens] };
      if (rel === '/api/admin/service-tokens' && method === 'POST') {
        const created = {
          id: '6'.repeat(32),
          label: body.label,
          scopes: [...body.scopes].sort(),
          ownerClass: false,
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
    const scrollCalls = [];
    const origScroll = d.w.HTMLElement.prototype.scrollIntoView;
    d.w.HTMLElement.prototype.scrollIntoView = function (opts) {
      scrollCalls.push({ tag: this.tagName, once: this.hasAttribute('data-service-token-once'), opts });
    };
    try {
      await mountPane(d, 'admin');
      assert.equal(d.qa('[data-service-token-row]').length, 5);
      assert.equal(d.q('[data-service-token-limit-notice]'), null);

      const chatBox = d.qa('fieldset label').find((l) => l.querySelector('span.font-mono')?.textContent === 'chat')?.querySelector('input[type="checkbox"]');
      await d.setValue(d.q('#service-token-name'), 'svc-6');
      await d.click(chatBox);
      await d.click(d.q('button[type="submit"]'));
      await d.waitFor(() => d.q('[data-service-token-once]'), { what: '6th token reveal card appears' });
      await d.settle();

      assert.equal(d.qa('[data-service-token-row]').length, 6);
      const once = d.q('[data-service-token-once]');
      assert.ok(once, 'reveal card is visible for 6th token');
      assert.equal(once.querySelector('textarea').value, SECRET);

      // Limit notice must NOT flash while the reveal card is open.
      assert.equal(d.q('[data-service-token-limit-notice]'), null, 'limit notice suppressed while reveal card open');
      assert.equal(d.q('[data-service-token-form-error]'), null, 'no red form error on successful 6th mint');
      assert.ok(
        !d.w.document.getElementById('root').textContent.includes('You already have 6 active service tokens'),
        'limit warning text absent while reveal card open',
      );

      // Reveal card scrolled smoothly into view and Copy button focused.
      const onceScroll = scrollCalls.find((c) => c.once);
      assert.ok(onceScroll, 'scrollIntoView called on reveal card');
      assert.deepEqual(onceScroll.opts, { behavior: 'smooth', block: 'start' });
      const copyBtn = once.querySelector('[data-secret-copy]');
      assert.ok(copyBtn, 'Copy button present with data-secret-copy');
      assert.equal(d.w.document.activeElement, copyBtn, 'Copy button receives focus when token minted');

      // Dismissing the reveal card reveals the 6-token limit notice.
      const doneBtn = [...once.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Done');
      assert.ok(doneBtn);
      await d.click(doneBtn);
      await d.settle();

      assert.equal(d.q('[data-service-token-once]'), null);
      const notice = d.q('[data-service-token-limit-notice]');
      assert.ok(notice, 'limit notice shown after dismissing reveal card');
      assert.ok(notice.textContent.includes('You already have 6 active service tokens'));

      // Trying to submit a 7th token shows the limit form error.
      const form = d.q('form');
      form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true }));
      await d.settle();
      const formErr = d.q('[data-service-token-form-error]');
      assert.ok(formErr, 'limit form error shown when submitting 7th token');
      assert.ok(formErr.textContent.includes('You already have 6 active service tokens'));
    } finally {
      d.w.HTMLElement.prototype.scrollIntoView = origScroll;
    }
  });
});

test('reveal card scroll respects prefers-reduced-motion', async () => {
  const tokens = [];
  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: [...tokens] };
      if (rel === '/api/admin/service-tokens' && method === 'POST') {
        const created = {
          id: '6'.repeat(32),
          label: body.label,
          scopes: [...body.scopes].sort(),
          ownerClass: false,
          createdAt: NOW,
          lastUsedAt: NOW,
          expiresAt: NOW + body.days * DAY,
        };
        tokens.push(created);
        return json({ ...created, token: 'nvs_qa_reduced_0123456789abcdef' }, 201);
      }
      return undefined;
    },
  }, async (d) => {
    const scrollCalls = [];
    const origScroll = d.w.HTMLElement.prototype.scrollIntoView;
    const origMatchMedia = d.w.matchMedia;
    d.w.matchMedia = (query) => ({
      matches: query === '(prefers-reduced-motion: reduce)',
      media: query,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
    });
    d.w.HTMLElement.prototype.scrollIntoView = function (opts) {
      scrollCalls.push({ once: this.hasAttribute('data-service-token-once'), opts });
    };
    try {
      await mountPane(d, 'admin');
      const chatBox = d.qa('fieldset label').find((l) => l.querySelector('span.font-mono')?.textContent === 'chat')?.querySelector('input[type="checkbox"]');
      await d.setValue(d.q('#service-token-name'), 'svc-reduced');
      await d.click(chatBox);
      await d.click(d.q('button[type="submit"]'));
      await d.waitFor(() => d.q('[data-service-token-once]'), { what: 'reveal card appears' });
      await d.settle();

      const onceScroll = scrollCalls.find((c) => c.once);
      assert.ok(onceScroll, 'scrollIntoView called on reveal card');
      assert.deepEqual(onceScroll.opts, { behavior: 'auto', block: 'start' });
    } finally {
      d.w.HTMLElement.prototype.scrollIntoView = origScroll;
      d.w.matchMedia = origMatchMedia;
    }
  });
});

test('Settings > Service tokens shows the static 3-line Diary-read lock note', async () => {
  await withDom(server, { hash: '#/settings' }, async (d) => {
    await mountPane(d, 'admin');
    const note = await d.waitFor(() => d.q('[data-diary-lock-note]'), { what: 'diary lock note' });
    assert.equal(note.getAttribute('role'), 'note');
    assert.ok(note.textContent.includes('Diary-read lock (24 hours)'));
    assert.ok(note.textContent.includes('nvs_*'));
    assert.ok(note.textContent.includes('A per-token fix is queued so unrelated tokens will not be paused.'));
  });
});
