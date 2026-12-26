'use strict';
// Settings > Constitution: unit tests for validation/diff helpers + jsdom component tests for
// admin edit/diff/save-confirm, version inspect/rollback-confirm, member read-only isolation,
// hash-mismatch fail-closed state, and Tier 2 additive instructions.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const NOW = Date.UTC(2026, 11, 19, 18, 0, 0);
const HASH_V1 = '111111111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const HASH_V2 = '222222222222bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const HASH_V3 = '333333333333cccccccccccccccccccccccccccccccccccccccccccccccccccc';

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function makeConstitutionBackend({ role = 'admin', hashMismatch = false, readOnlyOverride = undefined } = {}) {
  const state = {
    activeSeq: 2,
    versions: [
      {
        seq: 1,
        sha256: HASH_V1,
        content: '# Core Constitution\n\nRule 1: Protect private data.\n',
        authorId: 'u_admin',
        createdAt: NOW - 86_400_000,
        summary: 'Initial baseline rules',
      },
      {
        seq: 2,
        sha256: HASH_V2,
        content: '# Core Constitution\n\nRule 1: Protect private data.\nRule 2: Cite evidence honestly.\n',
        authorId: 'u_admin',
        createdAt: NOW - 3_600_000,
        summary: 'Add citation integrity rule',
      },
    ],
    events: [],
    instructions: {
      text: 'Prefer concise bullet points.',
      style: 'concise',
      advanced: { warmth: 'auto', enthusiasm: 'auto', headers: 'auto', emoji: 'auto' },
      language: 'British English',
      maxChars: 4000,
      updatedAt: NOW - 7_200_000,
    },
  };

  const handler = (rel, method = 'GET', body = null) => {
    if (rel === '/api/constitution' && method === 'GET') {
      if (hashMismatch) return json({ error: 'constitution integrity mismatch', code: 'HASH_MISMATCH' }, 500);
      const entry = state.versions.find((v) => v.seq === state.activeSeq) || null;
      const readOnly = readOnlyOverride !== undefined ? readOnlyOverride : role !== 'admin';
      return {
        active: entry ? { ...entry } : null,
        readOnly,
      };
    }

    if (rel === '/api/admin/constitution' && method === 'PUT') {
      if (role !== 'admin') return json({ error: 'Administrator access required.' }, 403);
      if (body && 'expectedActiveSeq' in body && body.expectedActiveSeq !== state.activeSeq) {
        return json({ error: 'constitution version conflict; reload to see the latest revision', code: 'CONFLICT', activeSeq: state.activeSeq }, 409);
      }
      const seq = state.versions.reduce((m, v) => Math.max(m, v.seq), 0) + 1;
      const next = {
        seq,
        sha256: HASH_V3,
        content: body.content,
        authorId: 'u_admin',
        createdAt: NOW,
        summary: String(body.summary || '').trim(),
      };
      state.versions.push(next);
      state.activeSeq = seq;
      return { seq: next.seq, sha256: next.sha256, createdAt: next.createdAt, summary: next.summary };
    }

    if (rel === '/api/admin/constitution/history' && method === 'GET') {
      if (role !== 'admin') return json({ error: 'Administrator access required.' }, 403);
      return {
        activeSeq: state.activeSeq,
        versions: state.versions.map((v) => ({
          seq: v.seq,
          sha256: v.sha256,
          authorId: v.authorId,
          createdAt: v.createdAt,
          summary: v.summary,
          active: v.seq === state.activeSeq,
        })),
        events: state.events,
      };
    }

    const verMatch = rel.match(/^\/api\/admin\/constitution\/versions\/(\d+)$/);
    if (verMatch && method === 'GET') {
      if (role !== 'admin') return json({ error: 'Administrator access required.' }, 403);
      const seq = Number(verMatch[1]);
      const entry = state.versions.find((v) => v.seq === seq);
      if (!entry) return json({ error: 'constitution version not found' }, 404);
      return { ...entry, active: entry.seq === state.activeSeq };
    }

    if (rel === '/api/admin/constitution/rollback' && method === 'POST') {
      if (role !== 'admin') return json({ error: 'Administrator access required.' }, 403);
      const seq = Number(body?.seq);
      const entry = state.versions.find((v) => v.seq === seq);
      if (!entry) return json({ error: 'constitution version not found' }, 404);
      state.activeSeq = seq;
      state.events.push({ kind: 'rollback', seq, by: 'u_admin', at: NOW });
      return { seq: entry.seq, sha256: entry.sha256, rolledBack: true };
    }

    if (rel === '/api/account/instructions' && method === 'GET') {
      return state.instructions;
    }

    if (rel === '/api/account/instructions' && method === 'PUT') {
      state.instructions = {
        ...state.instructions,
        text: String(body.text || '').trim(),
        style: body.style || state.instructions.style,
        advanced: body.advanced || state.instructions.advanced,
        language: String(body.language || '').trim(),
        updatedAt: NOW,
      };
      return state.instructions;
    }

    return json({}, 404);
  };

  return { state, handler };
}

async function mountPane(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  await d.ssr('/src/v2/i18n/common/index.ts');
  await d.ssr('/src/v2/i18n/settings/index.ts');
  const { ConstitutionPane } = await d.ssr('/src/v2/shell/ConstitutionPane.tsx');
  await d.mount(d.React.createElement(ConstitutionPane));
  await d.settle(120);
}

test('constitution-model validates drafts, computes UTF-8 bytes, hashes, and line diffs', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/constitution-model.ts');

  assert.equal(m.utf8ByteLength('abc'), 3);
  assert.equal(m.utf8ByteLength('é'), 2);
  assert.equal(m.utf8ByteLength('🔒'), 4);
  assert.equal(m.shortHash(HASH_V1), '111111111111');
  assert.equal(m.shortHash(HASH_V1, 8), '11111111');

  assert.equal(m.validateConstitutionDraft('   \n  ', '').ok, false);
  assert.equal(m.validateConstitutionDraft('   ', '').reason, 'empty');
  assert.equal(m.validateConstitutionDraft('x'.repeat(m.CONSTITUTION_MAX_BYTES), '').ok, true);
  assert.equal(m.validateConstitutionDraft('x'.repeat(m.CONSTITUTION_MAX_BYTES + 1), '').reason, 'tooLarge');
  assert.equal(m.validateConstitutionDraft('ok', 's'.repeat(201)).reason, 'summaryTooLong');
  assert.equal(m.validateConstitutionDraft('ok', '  short summary  ').trimmedSummary, 'short summary');

  assert.equal(m.isConstitutionDirty('a', 'a'), false);
  assert.equal(m.isConstitutionDirty('a', 'b'), true);
  assert.equal(m.nextVersionSeq(2, [{ seq: 1 }, { seq: 5 }]), 6);

  const diff = m.computeLineDiff('line 1\nline 2\nline 3', 'line 1\nline TWO\nline 3\nline 4');
  assert.equal(diff.truncated, false);
  assert.equal(diff.removed, 1);
  assert.equal(diff.added, 2);
  assert.ok(diff.lines.some((l) => l.kind === 'del' && l.text === 'line 2'));
  assert.ok(diff.lines.some((l) => l.kind === 'add' && l.text === 'line TWO'));
  assert.ok(diff.lines.some((l) => l.kind === 'add' && l.text === 'line 4'));
});

test('admin can view, diff, confirm-save a new version, inspect history, and confirm-rollback', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    const captured = [];
    const origFetch = global.fetch;
    global.fetch = (input, init = {}) => {
      const hdrs = Object.fromEntries(new Headers(init.headers || {}).entries());
      captured.push({ url: String(input).replace(/^https?:\/\/[^/]+/, ''), method: (init.method || 'GET').toUpperCase(), headers: hdrs });
      return origFetch(input, init);
    };
    d.w.document.cookie = 'cowork_csrf=synth-csrf-token-xxxxxxxxxxxxxxxxxxxxxxxxxx';
    try {
      await mountPane(d);
      await d.waitFor(() => d.q('[data-constitution-editor]'), { what: 'admin editor loaded' });
      await d.waitFor(() => d.q('[data-constitution-history] [data-constitution-version="1"]'), { what: 'history loaded' });

      assert.ok(d.q('[data-constitution-role-badge="admin"]'), 'shows admin editable badge');
      assert.ok(d.q('[data-constitution-injection-note]'), 'states injection status honestly');
      assert.equal(d.q('[data-constitution-save]').disabled, true, 'save disabled until dirty');

      // Edit content + summary, check diff tab, confirm save.
      const nextText = '# Core Constitution\n\nRule 1: Protect private data.\nRule 2: Cite evidence honestly.\nRule 3: Yield to the owner.\n';
      await d.setValue(d.q('[data-constitution-editor]'), nextText);
      await d.setValue(d.q('[data-constitution-summary]'), 'Add owner yield rule');
      await d.settle(40);
      assert.equal(d.q('[data-constitution-save]').disabled, false, 'save enabled when valid and dirty');

      await d.click(d.q('[data-constitution-tab="diff"]'));
      await d.waitFor(() => d.q('[data-constitution-diff]'), { what: 'diff preview rendered' });
      assert.ok(d.q('[data-constitution-diff]').textContent.includes('Rule 3: Yield to the owner.'));

      await d.click(d.q('[data-constitution-save]'));
      await d.waitFor(() => d.q('[data-constitution-save-dialog]'), { what: 'save confirmation dialog opened' });
      await d.click(d.q('[data-constitution-confirm-save]'));
      await d.waitFor(() => d.q('[data-constitution-notice]'), { what: 'save confirmation banner rendered' });

      assert.ok(d.q('[data-constitution-notice]').textContent.includes('v3'), 'banner names saved version');
      const putReq = captured.find((r) => r.url === '/api/admin/constitution' && r.method === 'PUT');
      assert.ok(putReq, 'PUT /api/admin/constitution called');
      assert.equal(putReq.headers['x-csrf-token'], 'synth-csrf-token-xxxxxxxxxxxxxxxxxxxxxxxxxx', 'CSRF header attached');
      assert.equal(putReq.headers.authorization, undefined, 'never sends Authorization header');
      assert.equal(state.activeSeq, 3);

      // Inspect v1 via GET /api/admin/constitution/versions/1.
      await d.click(d.q('[data-constitution-inspect="1"]'));
      await d.waitFor(() => d.q('[data-constitution-version-panel="1"]'), { what: 'v1 snapshot panel opened' });
      await d.waitFor(() => d.q('[data-constitution-version-panel="1"]').textContent.includes('Rule 1: Protect private data.'), { what: 'v1 content rendered' });
      assert.ok(d.requests.some((r) => r.url === '/api/admin/constitution/versions/1' && r.method === 'GET'));

      // Roll back to v1 through confirmation dialog.
      await d.click(d.q('[data-constitution-rollback="1"]'));
      await d.waitFor(() => d.q('[data-constitution-rollback-dialog]'), { what: 'rollback confirm dialog opened' });
      await d.click(d.q('[data-constitution-confirm-rollback]'));
      await d.waitFor(() => d.q('[data-constitution-notice]')?.textContent.includes('v1'), { what: 'rollback banner rendered' });

      const rbReq = captured.find((r) => r.url === '/api/admin/constitution/rollback' && r.method === 'POST');
      assert.ok(rbReq, 'POST /api/admin/constitution/rollback called');
      assert.equal(rbReq.headers['x-csrf-token'], 'synth-csrf-token-xxxxxxxxxxxxxxxxxxxxxxxxxx', 'CSRF header attached on rollback');
      assert.equal(state.activeSeq, 1);
    } finally {
      global.fetch = origFetch;
    }
  });
});

test('non-admin member sees clear read-only Tier 1 state and sends zero /api/admin/constitution requests', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'member' });
  await withDom(server, { role: 'member', hash: '#/settings/constitution', handler }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-constitution-readonly-text]'), { what: 'read-only text loaded' });

    assert.ok(d.q('[data-constitution-role-badge="readonly"]'), 'shows read-only badge');
    assert.ok(d.q('[data-constitution-readonly]'), 'shows read-only container');
    assert.equal(d.q('[data-constitution-editor]'), null, 'no Tier 1 editor for members');
    assert.equal(d.q('[data-constitution-save]'), null, 'no Save button for members');
    assert.equal(d.q('[data-constitution-history]'), null, 'no admin history section for members');
    assert.ok(d.q('[data-constitution-readonly-text]').textContent.includes('Rule 2: Cite evidence honestly.'));

    const adminHits = d.requests.filter((r) => r.url.startsWith('/api/admin/constitution'));
    assert.deepEqual(adminHits, [], 'zero admin constitution requests made by member');

    // Member can still edit their own Tier 2 additive instructions.
    await d.waitFor(() => d.q('[data-constitution-tier2-editor]'), { what: 'tier 2 editor loaded' });
    await d.setValue(d.q('[data-constitution-tier2-editor]'), 'Prefer tables for comparisons.');
    await d.click(d.q('[data-constitution-tier2-save]'));
    await d.waitFor(() => d.q('[data-constitution-tier2-notice]'), { what: 'tier 2 saved notice' });
    assert.equal(state.instructions.text, 'Prefer tables for comparisons.');
  });
});

test('server readOnly=true forces read-only UI even for admin role', async () => {
  const { handler } = makeConstitutionBackend({ role: 'admin', readOnlyOverride: true });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-constitution-readonly-text]'), { what: 'read-only fallback rendered' });
    assert.equal(d.q('[data-constitution-editor]'), null);
    assert.equal(d.q('[data-constitution-history]'), null);
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/constitution')), []);
  });
});

function assertFailClosedErrorState(d, label) {
  assert.equal(d.q('[data-constitution-editor]'), null, `${label}: editor blocked`);
  assert.equal(d.q('[data-constitution-save]'), null, `${label}: save button blocked`);
  assert.equal(d.q('[data-constitution-summary]'), null, `${label}: summary input blocked`);
  assert.equal(d.q('[data-constitution-tab="edit"]'), null, `${label}: edit tab hidden`);
  assert.equal(d.q('[data-constitution-tab="diff"]'), null, `${label}: diff tab hidden`);
  assert.equal(d.q('[data-constitution-tier1]'), null, `${label}: Tier 1 panel hidden`);
  assert.equal(d.q('[data-constitution-readonly]'), null, `${label}: member read-only fallback hidden`);
  assert.equal(d.q('[data-constitution-history]'), null, `${label}: empty history card hidden`);
  assert.equal(d.text().includes('No Core Constitution has been published yet.'), false, `${label}: no unpublished copy`);
  assert.equal(d.text().includes('No saved revisions yet.'), false, `${label}: no empty history copy`);
  assert.ok(d.q('[data-constitution-retry]'), `${label}: retry button rendered`);
}

test('HASH_MISMATCH fails closed with integrity alert only and blocks editing', async () => {
  const { handler } = makeConstitutionBackend({ role: 'admin', hashMismatch: true });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-constitution-error]'), { what: 'integrity error alert shown' });
    const alertText = d.q('[data-constitution-error]').textContent;
    assert.ok(alertText.includes('Integrity check failed'), 'shows integrity alert title');
    assert.ok(alertText.includes('does not match its pinned SHA-256 hash'), 'shows integrity alert body');
    assert.equal(d.qa('[data-constitution-error]').length, 1, 'shows single integrity alert');
    assert.equal(d.text().includes('only administrators can edit'), false, 'no member read-only explanation');
    assertFailClosedErrorState(d, 'HASH_MISMATCH');
  });
});

for (const tc of [
  {
    name: 'HTTP 500 load failure blocks editing and recovers on retry',
    makeError: () => ({ status: 500, body: { error: 'corrupt constitution index' } }),
    expectedBody: 'Could not load the Core Constitution. Try again.',
    testRetry: true,
  },
  {
    name: 'HTTP 503 load failure blocks editing and shows load error state',
    makeError: () => ({ status: 503, body: { error: 'constitution storage unavailable' } }),
    expectedBody: 'Could not load the Core Constitution. Try again.',
    testRetry: false,
  },
  {
    name: 'network error on Tier 1 load blocks editing and shows load error state',
    makeError: () => new TypeError('Failed to fetch'),
    expectedBody: 'Could not load the Core Constitution. Try again.',
    testRetry: false,
  },
]) {
  test(tc.name, async () => {
    let fail = true;
    const base = makeConstitutionBackend({ role: 'admin' });
    const err = tc.makeError();
    const handler = (rel, method = 'GET', body = null) => {
      if (rel === '/api/constitution' && method === 'GET' && fail) {
        if (err instanceof Error) return Promise.reject(err);
        return json(err.body, err.status);
      }
      return base.handler(rel, method, body);
    };
    await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
      await mountPane(d);
      await d.waitFor(() => d.q('[data-constitution-error]'), { what: 'load error alert shown' });
      const alertText = d.q('[data-constitution-error]').textContent;
      assert.ok(alertText.includes('Could not load Core Constitution'), `${tc.name}: shows load failed title`);
      assert.ok(alertText.includes(tc.expectedBody), `${tc.name}: shows load failed copy`);
      assert.equal(alertText.includes('Integrity check failed'), false, `${tc.name}: distinct from HASH_MISMATCH`);
      assertFailClosedErrorState(d, tc.name);

      if (tc.testRetry) {
        fail = false;
        await d.click(d.q('[data-constitution-retry]'));
        await d.waitFor(() => d.q('[data-constitution-editor]'), { what: 'editor appears after retry' });
        assert.equal(d.q('[data-constitution-error]'), null, 'error clears after retry');
        assert.ok(d.q('[data-constitution-editor]').value.includes('Rule 2: Cite evidence honestly.'), 'loaded real content after retry');
      }
    });
  });
}

test('inspectVersion ignores out-of-order stale response when switching versions', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    const origFetch = global.fetch;
    let releaseV1;
    let releaseV2;
    const v1Pending = new Promise((resolve) => { releaseV1 = resolve; });
    const v2Pending = new Promise((resolve) => { releaseV2 = resolve; });

    global.fetch = async (url, init = {}) => {
      const s = String(url);
      if (s === '/api/admin/constitution/versions/1') {
        await v1Pending;
        const entry = state.versions.find((v) => v.seq === 1);
        return json({ ...entry, content: `${entry.content}
STALE_V1_MARKER`, active: false }, 200);
      }
      if (s === '/api/admin/constitution/versions/2') {
        await v2Pending;
        const entry = state.versions.find((v) => v.seq === 2);
        return json({ ...entry, active: true }, 200);
      }
      return origFetch(url, init);
    };

    try {
      await mountPane(d);
      await d.waitFor(() => d.q('[data-constitution-history] [data-constitution-version="2"]'), { what: 'history loaded' });

      // Start slow inspect of v1, then switch to v2 before v1 resolves.
      await d.click(d.q('[data-constitution-inspect="1"]'));
      await d.click(d.q('[data-constitution-inspect="2"]'));
      await d.waitFor(() => d.q('[data-constitution-version-panel="2"]'), { what: 'v2 panel open' });

      // Resolve v2 first and verify its content appears.
      releaseV2();
      await d.waitFor(
        () => d.q('[data-constitution-version-panel="2"]')?.textContent.includes('Rule 2: Cite evidence honestly.'),
        { what: 'v2 content rendered' },
      );

      // Now resolve the stale v1 request and ensure it does not overwrite v2.
      releaseV1();
      await new Promise((resolve) => setTimeout(resolve, 60));
      const panel2 = d.q('[data-constitution-version-panel="2"]');
      assert.ok(panel2, 'v2 panel remains open');
      assert.equal(d.q('[data-constitution-version-panel="1"]'), null, 'v1 panel is closed');
      assert.ok(panel2.textContent.includes('Rule 2: Cite evidence honestly.'), 'v2 content preserved');
      assert.equal(panel2.textContent.includes('STALE_V1_MARKER'), false, 'stale v1 response ignored');
    } finally {
      releaseV1?.();
      releaseV2?.();
      global.fetch = origFetch;
    }
  });
});

test('save sends expectedActiveSeq and handles 409 conflict without losing draft', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'admin' });
  const putBodies = [];
  const wrapped = (rel, method = 'GET', body = null) => {
    if (rel === '/api/admin/constitution' && method === 'PUT') putBodies.push(body);
    return handler(rel, method, body);
  };
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler: wrapped }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-constitution-editor]'), { what: 'editor loaded' });

    // Edit draft while another tab advances activeSeq to 3.
    const draft = '# Core Constitution\n\nRule 1: Protect private data.\nRule 3: My unsaved draft.\n';
    await d.setValue(d.q('[data-constitution-editor]'), draft);
    await d.setValue(d.q('[data-constitution-summary]'), 'Add rule 3');
    state.versions.push({
      seq: 3,
      sha256: HASH_V3,
      content: '# Core Constitution\n\nRule 1: Protect private data.\nRule 2: Cite evidence honestly.\nRule 2b: Remote save.\n',
      authorId: 'u_other_admin',
      createdAt: NOW,
      summary: 'Remote concurrent edit',
    });
    state.activeSeq = 3;

    await d.click(d.q('[data-constitution-save]'));
    await d.waitFor(() => d.q('[data-constitution-confirm-save]'), { what: 'save dialog open' });
    await d.click(d.q('[data-constitution-confirm-save]'));

    await d.waitFor(() => d.q('[data-constitution-conflict]'), { what: 'conflict banner shown' });
    assert.equal(putBodies[0].expectedActiveSeq, 2, 'sent loaded activeSeq=2');
    assert.ok(d.q('[data-constitution-conflict]').textContent.includes('v3'), 'conflict banner names server version v3');
    assert.equal(d.q('[data-constitution-editor]').value, draft, 'user draft preserved on 409');
    assert.equal(d.q('[data-constitution-summary]').value, 'Add rule 3', 'user summary preserved on 409');

    // Refresh & keep draft updates activeSeq to 3 while preserving draft, so next save succeeds with expectedActiveSeq=3.
    await d.click(d.q('[data-constitution-conflict-compare]'));
    await d.waitFor(() => !d.q('[data-constitution-conflict]'), { what: 'conflict banner cleared' });
    await d.waitFor(() => d.q('[data-constitution-active-version]')?.textContent.includes('v3'), { what: 'active updated to v3' });
    assert.equal(d.q('[data-constitution-editor]').value, draft, 'draft preserved after refresh & keep');

    await d.click(d.q('[data-constitution-save]'));
    await d.waitFor(() => d.q('[data-constitution-confirm-save]'), { what: 'save dialog open again' });
    await d.click(d.q('[data-constitution-confirm-save]'));
    await d.waitFor(() => d.q('[data-constitution-active-version]')?.textContent.includes('v4'), { what: 'saved as v4' });
    assert.equal(putBodies[1].expectedActiveSeq, 3, 'second save sent updated activeSeq=3');
  });
});

test('history card does not flash empty copy while loading on initial load or retry', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    const origFetch = global.fetch;
    let failFirst = true;
    let releaseHistory;
    let historyCalls = 0;
    const historyPending = new Promise((resolve) => { releaseHistory = resolve; });

    global.fetch = async (url, init = {}) => {
      const s = String(url);
      if (s === '/api/constitution' && failFirst) {
        failFirst = false;
        return json({ error: 'temporary failure' }, 500);
      }
      if (s === '/api/admin/constitution/history') {
        historyCalls += 1;
        await historyPending;
        return json({
          activeSeq: state.activeSeq,
          versions: state.versions.map((v) => ({
            seq: v.seq,
            sha256: v.sha256,
            authorId: v.authorId,
            createdAt: v.createdAt,
            summary: v.summary,
            active: v.seq === state.activeSeq,
          })),
          events: [],
        }, 200);
      }
      return origFetch(url, init);
    };

    try {
      await mountPane(d);
      await d.waitFor(() => d.q('[data-constitution-retry]'), { what: 'error shown' });

      // Retry: /api/constitution succeeds while /api/admin/constitution/history is still in flight.
      await d.click(d.q('[data-constitution-retry]'));
      await d.waitFor(() => d.q('[data-constitution-history]'), { what: 'history card mounted' });
      assert.equal(d.text().includes('No saved revisions yet.'), false, 'must not flash empty copy while history loads');
      assert.ok(d.q('[data-constitution-history-loading]'), 'shows loading state while history loads');

      releaseHistory();
      await d.waitFor(() => d.q('[data-constitution-history] [data-constitution-version="2"]'), { what: 'history rows rendered' });
      assert.equal(historyCalls, 1);
    } finally {
      releaseHistory?.();
      global.fetch = origFetch;
    }
  });
});

test('loadHistory ignores stale response invalidated by loadToken bump on unmount/remount', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    const origFetch = global.fetch;
    let releaseStale;
    let callNum = 0;
    const stalePending = new Promise((resolve) => { releaseStale = resolve; });

    global.fetch = async (url, init = {}) => {
      const s = String(url);
      if (s === '/api/admin/constitution/history') {
        callNum += 1;
        if (callNum === 1) {
          await stalePending;
          return json({
            activeSeq: 1,
            versions: [{ seq: 1, sha256: HASH_V1, authorId: 'u_admin', createdAt: NOW, summary: 'STALE_HISTORY_MARKER', active: true }],
            events: [],
          }, 200);
        }
        return json({
          activeSeq: state.activeSeq,
          versions: state.versions.map((v) => ({
            seq: v.seq,
            sha256: v.sha256,
            authorId: v.authorId,
            createdAt: v.createdAt,
            summary: v.summary,
            active: v.seq === state.activeSeq,
          })),
          events: [],
        }, 200);
      }
      return origFetch(url, init);
    };

    try {
      await mountPane(d);
      await d.waitFor(() => callNum >= 1, { what: 'stale history fetch started' });
      assert.equal(d.text().includes('No saved revisions yet.'), false, 'no empty copy flash while pending');

      // Re-run effect (unmount bumps loadToken) and mount a fresh pane whose history loads immediately.
      const { ConstitutionPane } = await d.ssr('/src/v2/shell/ConstitutionPane.tsx');
      await d.mount(d.React.createElement(ConstitutionPane, { key: 'fresh' }));
      await d.waitFor(() => d.q('[data-constitution-history] [data-constitution-version="2"]'), { what: 'fresh history loaded' });

      // Release stale history #1 and confirm it cannot overwrite fresh state.
      releaseStale();
      await new Promise((resolve) => setTimeout(resolve, 60));
      assert.equal(d.text().includes('STALE_HISTORY_MARKER'), false, 'stale history response ignored');
      assert.ok(d.q('[data-constitution-history] [data-constitution-version="2"]'), 'fresh history preserved');
    } finally {
      releaseStale?.();
      global.fetch = origFetch;
    }
  });
});

test('save and conflict buttons are disabled while tier1 refresh is in flight', async () => {
  const { handler, state } = makeConstitutionBackend({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/settings/constitution', handler }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-constitution-editor]'), { what: 'editor loaded' });

    const draft = '# Core Constitution\n\nRule 1: Protect private data.\nRule 3: Draft.\n';
    await d.setValue(d.q('[data-constitution-editor]'), draft);
    state.versions.push({
      seq: 3,
      sha256: HASH_V3,
      content: '# Core Constitution\n\nRemote.\n',
      authorId: 'u_other',
      createdAt: NOW,
      summary: 'Remote',
    });
    state.activeSeq = 3;

    await d.click(d.q('[data-constitution-save]'));
    await d.waitFor(() => d.q('[data-constitution-confirm-save]'), { what: 'confirm dialog' });
    await d.click(d.q('[data-constitution-confirm-save]'));
    await d.waitFor(() => d.q('[data-constitution-conflict]'), { what: 'conflict banner' });

    const origFetch = global.fetch;
    let release;
    const gate = new Promise((resolve) => { release = resolve; });
    global.fetch = async (url, init = {}) => {
      if (String(url) === '/api/constitution') await gate;
      return origFetch(url, init);
    };
    try {
      await d.click(d.q('[data-constitution-conflict-compare]'));
      await d.waitFor(() => d.q('[data-constitution-save]')?.disabled === true, { what: 'save disabled during refresh' });
      assert.equal(d.q('[data-constitution-conflict]'), null, 'conflict banner cleared on refresh');
      release();
      await d.waitFor(() => d.q('[data-constitution-save]')?.disabled === false, { what: 'save re-enabled after refresh' });
    } finally {
      release?.();
      global.fetch = origFetch;
    }
  });
});
