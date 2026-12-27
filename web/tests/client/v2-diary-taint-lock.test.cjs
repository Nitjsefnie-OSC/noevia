'use strict';
// Settings > Service tokens: Diary read lock (per-token + whole-account) UI tests.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const NOW = Date.UTC(2026, 11, 21, 18, 0, 0);
const HOUR = 3600000;
const TOK_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const TOK_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('diary-bridge-api parses status strictly and rejects invalid entries', async () => {
  const m = await server.ssrLoadModule('/src/v2/data/diary-bridge-api.ts');

  assert.equal(m.parseDiaryBridgeStatus(null), null);
  assert.equal(m.parseDiaryBridgeStatus({}), null);

  const parsed = m.parseDiaryBridgeStatus({
    enabled: true,
    surfaceBEnabled: true,
    diaryTainted: true,
    accountTainted: false,
    taintStoreCorrupt: false,
    taintScopeMode: 'token',
    taintMinClearHours: 24,
    taintLastReadAtMs: NOW - HOUR,
    taintMinClearAtMs: NOW + 23 * HOUR,
    lastTokenId: TOK_A,
    activeGrants: [],
    taintedLineageCount: 2,
    taintedTokens: [
      {
        tokenId: TOK_A,
        label: 'diary-bridge-consumer',
        tokenPresent: true,
        tainted: true,
        firstTaintedAtMs: NOW - HOUR,
        lastReadAtMs: NOW - HOUR,
        minClearAtMs: NOW + 23 * HOUR,
        readCount: 3,
        canClearNow: false,
        hasActiveGrant: false,
      },
      // Invalid non-hex ID must be dropped calmly
      {
        tokenId: 'NOT-VALID-HEX',
        label: 'bad',
        tokenPresent: true,
        tainted: true,
        lastReadAtMs: NOW,
        minClearAtMs: NOW + HOUR,
      },
    ],
  });
  assert.equal(parsed.taintScopeMode, 'token');
  assert.equal(parsed.taintedTokens.length, 1);
  assert.equal(parsed.taintedTokens[0].tokenId, TOK_A);
  assert.equal(parsed.taintedLineageCount, 2);
});

const TOKENS = [
  {
    id: TOK_A,
    label: 'diary-bridge-consumer',
    scopes: ['inference:local'],
    ownerClass: false,
    createdAt: NOW - 10 * HOUR,
    lastUsedAt: NOW - HOUR,
    expiresAt: NOW + 240 * HOUR,
  },
  {
    id: TOK_B,
    label: 'everyday-helper',
    scopes: ['chat'],
    ownerClass: false,
    createdAt: NOW - 10 * HOUR,
    lastUsedAt: NOW - HOUR,
    expiresAt: NOW + 240 * HOUR,
  },
];

async function mountDiaryLock(d) {
  const { ServiceTokensPane } = await d.ssr('/src/v2/shell/ServiceTokensPane.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const user = { id: 'u1', username: 'owner', displayName: 'Owner', role: 'admin', diaryEnabled: true };
  await d.mount(
    d.React.createElement(
      SessionContext.Provider,
      { value: { user, signOut: async () => {} } },
      d.React.createElement(ServiceTokensPane),
    ),
  );
  await d.settle();
}

test('DiaryTaintStatus renders clean, cooldown, ready-to-clear, whole-account, corrupt, and revoked states', async () => {
  // 1. Clean
  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: TOKENS };
      if (rel === '/api/diary/hermes-bridge/status' && method === 'GET') {
        return {
          enabled: true,
          surfaceBEnabled: true,
          diaryTainted: false,
          accountTainted: false,
          taintStoreCorrupt: false,
          taintScopeMode: 'token',
          taintMinClearHours: 24,
          activeGrants: [],
          taintedTokens: [],
          taintedLineageCount: 0,
        };
      }
      return undefined;
    },
  }, async (d) => {
    await mountDiaryLock(d);
    assert.ok(d.q('[data-diary-lock-state="clean"]'));
    assert.match(d.w.document.body.textContent, /only the key that read it, and its sessions/);
    assert.equal(d.qa('[data-diary-locked-badge]').length, 0);
  });

  // 2. Per-token locked (cooldown active -> button disabled + row badge only on locked token)
  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: TOKENS };
      if (rel === '/api/diary/hermes-bridge/status' && method === 'GET') {
        return {
          enabled: true,
          surfaceBEnabled: true,
          diaryTainted: true,
          accountTainted: false,
          taintStoreCorrupt: false,
          taintScopeMode: 'token',
          taintMinClearHours: 24,
          taintLastReadAtMs: Date.now() - HOUR,
          taintMinClearAtMs: Date.now() + 23 * HOUR,
          activeGrants: [],
          taintedTokens: [
            {
              tokenId: TOK_A,
              label: 'diary-bridge-consumer',
              tokenPresent: true,
              tainted: true,
              firstTaintedAtMs: Date.now() - HOUR,
              lastReadAtMs: Date.now() - HOUR,
              minClearAtMs: Date.now() + 23 * HOUR,
              readCount: 2,
              canClearNow: false,
              hasActiveGrant: false,
            },
          ],
          taintedLineageCount: 1,
        };
      }
      return undefined;
    },
  }, async (d) => {
    await mountDiaryLock(d);
    assert.ok(d.q('[data-diary-lock-state="per-token-locked"]'));
    const btn = d.q(`[data-diary-lock-clear-token="${TOK_A}"]`);
    assert.equal(btn.disabled, true);
    assert.equal(d.qa('[data-service-token-row="diary-bridge-consumer"] [data-diary-locked-badge]').length, 1);
    assert.equal(d.qa('[data-service-token-row="everyday-helper"] [data-diary-locked-badge]').length, 0);
  });

  // 3. Per-token ready to clear -> confirm dialog -> sends tokenId + confirmed: true
  let cleared = false;
  let bodySent = null;
  const seen = [];
  await withDom(server, {
    role: 'admin',
    handler: (rel, method, body) => {
      seen.push(rel);
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: TOKENS };
      if (rel === '/api/diary/hermes-bridge/status' && method === 'GET') {
        return {
          enabled: true,
          surfaceBEnabled: true,
          diaryTainted: !cleared,
          accountTainted: false,
          taintStoreCorrupt: false,
          taintScopeMode: 'token',
          taintMinClearHours: 24,
          activeGrants: [],
          taintedTokens: cleared ? [] : [
            {
              tokenId: TOK_A,
              label: 'diary-bridge-consumer',
              tokenPresent: true,
              tainted: true,
              firstTaintedAtMs: Date.now() - 25 * HOUR,
              lastReadAtMs: Date.now() - 25 * HOUR,
              minClearAtMs: Date.now() - HOUR,
              readCount: 1,
              canClearNow: true,
              hasActiveGrant: false,
            },
          ],
          taintedLineageCount: 0,
        };
      }
      if (rel === '/api/diary/hermes-bridge/taint/clear' && method === 'POST') {
        bodySent = typeof body === 'string' ? JSON.parse(body) : body;
        cleared = true;
        return { cleared: true, wasTainted: true, clearedAtMs: Date.now(), tokenId: TOK_A };
      }
      return undefined;
    },
  }, async (d) => {
    await mountDiaryLock(d);
    const btn = d.q(`[data-diary-lock-clear-token="${TOK_A}"]`);
    assert.equal(btn.disabled, false);
    await d.click(btn);
    await d.settle();
    const confirmBtn = [...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => /Lift the lock/i.test(b.textContent));
    assert.ok(confirmBtn, 'confirm dialog button visible');
    await d.click(confirmBtn);
    await d.settle();
    assert.deepEqual(bodySent, { confirmed: true, tokenId: TOK_A });
    assert.ok(d.q('[data-diary-lock-state="clean"]'));
    assert.ok(seen.every((u) => u.startsWith('/api/')), 'no external requests');
  });

  // 4. Corrupt taint file -> fail-closed alert, NO clear button
  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: TOKENS };
      if (rel === '/api/diary/hermes-bridge/status' && method === 'GET') {
        return {
          enabled: true,
          surfaceBEnabled: true,
          diaryTainted: true,
          accountTainted: true,
          taintStoreCorrupt: true,
          taintScopeMode: 'token',
          taintMinClearHours: 24,
          activeGrants: [],
          taintedTokens: [],
          taintedLineageCount: 0,
        };
      }
      return undefined;
    },
  }, async (d) => {
    await mountDiaryLock(d);
    assert.ok(d.q('[data-diary-lock-state="corrupt"]'));
    assert.equal(d.q('[data-diary-lock-clear-account]'), null);
    assert.equal(d.q('[data-diary-lock-clear-token]'), null);
  });

  // 5. Whole-account locked. With both deployment switches off the panel is not there at all; in
  // per-token mode an old whole-account lock can be cleared while a grant is active.
  for (const { mode, persistent, grants, shown, canClear } of [
    { mode: 'account', persistent: false, grants: [], shown: false },
    { mode: 'account', persistent: true, grants: [], shown: true, canClear: true },
    { mode: 'account', persistent: true, grants: [{}], shown: true, canClear: false },
    { mode: 'token', persistent: true, grants: [{}], shown: true, canClear: true },
  ]) {
    const name = `${mode}, persistent ${persistent}, ${grants.length} grants`;
    await withDom(server, {
      role: 'admin',
      handler: (rel, method) => {
        if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: TOKENS };
        if (rel === '/api/diary/hermes-bridge/status' && method === 'GET') {
          return {
            enabled: true,
            surfaceBEnabled: true,
            diaryTainted: true,
            accountTainted: true,
            taintStoreCorrupt: false,
            taintScopeMode: mode,
            persistentGrantEnabled: persistent,
            taintMinClearHours: 24,
            taintLastReadAtMs: Date.now() - 25 * HOUR,
            taintMinClearAtMs: Date.now() - HOUR,
            activeGrants: grants,
            taintedTokens: [],
            taintedLineageCount: 0,
          };
        }
        return undefined;
      },
    }, async (d) => {
      await mountDiaryLock(d);
      assert.equal(!!d.q('[data-diary-lock-state="account-locked"]'), shown, name);
      if (shown) assert.equal(d.q('[data-diary-lock-clear-account]').disabled, !canClear, name);
    });
  }

  // 6. Revoked tombstone
  const revId = 'cccccccccccccccccccccccccccccccc';
  await withDom(server, {
    role: 'admin',
    handler: (rel, method) => {
      if (rel === '/api/admin/service-tokens' && method === 'GET') return { tokens: TOKENS };
      if (rel === '/api/diary/hermes-bridge/status' && method === 'GET') {
        return {
          enabled: true,
          surfaceBEnabled: true,
          diaryTainted: true,
          accountTainted: false,
          taintStoreCorrupt: false,
          taintScopeMode: 'token',
          taintMinClearHours: 24,
          activeGrants: [],
          taintedTokens: [
            {
              tokenId: revId,
              label: 'old-diary-token',
              tokenPresent: false,
              tainted: true,
              firstTaintedAtMs: Date.now() - 2 * HOUR,
              lastReadAtMs: Date.now() - 2 * HOUR,
              minClearAtMs: Date.now() + 22 * HOUR,
              readCount: 1,
              canClearNow: false,
              hasActiveGrant: false,
            },
          ],
          taintedLineageCount: 0,
        };
      }
      return undefined;
    },
  }, async (d) => {
    await mountDiaryLock(d);
    assert.ok(d.q(`[data-diary-lock-token="${revId}"][data-diary-lock-revoked="true"]`));
    assert.match(d.w.document.body.textContent, /Revoked/);
  });
});
