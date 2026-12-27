'use strict';
// A83 Piece C tests: Settings admin controls (10 embedding, 11 reranker, 12 decision service, 15 allowed routing modes).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function setSelect(d, el, value) {
  assert.ok(el, 'expected select element');
  await d.act(async () => {
    Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, value);
    el.dispatchEvent(new d.w.Event('change', { bubbles: true }));
  });
}

function dialogConfirmButton(d) {
  const buttons = d.qa('[role="alertdialog"] button');
  assert.ok(buttons.length >= 2, `expected alertdialog with cancel + confirm buttons (found ${buttons.length})`);
  return buttons[buttons.length - 1];
}

function dialogCancelButton(d) {
  const buttons = d.qa('[role="alertdialog"] button');
  assert.ok(buttons.length >= 2, 'expected alertdialog with cancel button');
  return buttons[0];
}

// ── 0. Non-admin gating: zero controls and zero admin requests ───────────────────────────────

test('Piece C admin guard: member sees none of 10/11/12/15 and triggers zero admin API calls', async () => {
  const seen = [];
  const handler = (rel, method) => {
    const p = rel.split('?')[0];
    seen.push(`${method} ${p}`);
    if (p === '/api/routing-mode') return { enabled: true, mode: 'local', storedMode: 'local', whenSensitive: 'ask', allowed: ['local', 'hybrid'], admin: false, cloud: { providerId: '', fast: '', smart: '', code: '' } };
    if (p === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (p === '/api/chat-vault-mirror/preferences') return { enabled: false, available: false };
    if (p === '/api/routing-default') return { routing: 'auto' };
    if (p === '/api/reasoning-settings') return { default: 'default', maxEffort: 'high', admin: false };
    if (p === '/api/sampling-settings') return { enabled: false, admin: false };
    if (p === '/api/models/installed') return [];
    if (p === '/api/auto-roles') return { configured: true, roles: { fast: '', smart: '' } };
    return undefined;
  };
  await withDom(server, { role: 'member', handler }, async (d) => {
    const { EnginePane, PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    const { RerankerAdminSection } = await d.ssr('/src/v2/shell/RerankerAdminSection.tsx');
    const { DecisionServiceSection } = await d.ssr('/src/v2/shell/DecisionServiceSection.tsx');
    const { AllowedRoutingModesSection } = await d.ssr('/src/v2/shell/AllowedRoutingModesSection.tsx');

    await d.mount(d.React.createElement(EnginePane));
    await d.settle(120);
    assert.equal(d.q('[data-admin-embedding]'), null, 'member does not see embedding admin');
    assert.equal(d.q('[data-admin-reranker]'), null, 'member does not see reranker admin');
    assert.equal(d.q('[data-admin-decision]'), null, 'member does not see decision admin');

    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(120);
    assert.equal(d.q('[data-admin-routing-allowed]'), null, 'member does not see allowed routing modes');

    // Each component must also enforce its own admin guard when mounted directly
    await d.mount(d.React.createElement(d.React.Fragment, null,
      d.React.createElement(EmbeddingAdminSection),
      d.React.createElement(RerankerAdminSection),
      d.React.createElement(DecisionServiceSection),
      d.React.createElement(AllowedRoutingModesSection, { allowed: ['local'], onSaved: () => {} }),
    ));
    await d.settle(120);
    assert.equal(d.q('[data-admin-embedding]'), null, 'direct EmbeddingAdminSection hides from member');
    assert.equal(d.q('[data-admin-reranker]'), null, 'direct RerankerAdminSection hides from member');
    assert.equal(d.q('[data-admin-decision]'), null, 'direct DecisionServiceSection hides from member');
    assert.equal(d.q('[data-admin-routing-allowed]'), null, 'direct AllowedRoutingModesSection hides from member');
  });
  const forbidden = seen.filter((s) => /\/api\/(embedding|models\/reranker|admin\/decision-settings|routing-mode\/allowed)/.test(s));
  assert.deepEqual(forbidden, [], `member must never probe admin routes: ${forbidden.join(', ')}`);
});

// ── 10. Embedding model ──────────────────────────────────────────────────────────────────────

test('10 Embedding: warns before start, sends scope:projects, shows real server progress, supports cancel/switch/rollback/finish, ignores Diary', async () => {
  const posts = [];
  let stage = 'idle'; // idle -> reindexing -> ready -> switched -> finished
  const makeStatus = () => {
    const base = {
      active: { profile: 'nomic-v1', model: stage === 'switched' || stage === 'finished' ? 'Synthetic-Embed-V2' : 'Synthetic-Embed-V1', baseUrl: null },
      next: stage === 'reindexing' || stage === 'ready' ? { profile: 'embeddinggemma-2', model: 'Synthetic-Embed-V2', baseUrl: null } : null,
      previous: stage === 'switched' ? { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: null } : null,
      source: 'saved',
      coverage: {
        active: { indexes: 2, chunks: 1000, vectors: 1000, unavailable: 0, complete: true, ready: true },
        next: stage === 'reindexing'
          ? { indexes: 2, chunks: 1000, vectors: 420, unavailable: 1, complete: false, ready: false }
          : stage === 'ready'
            ? { indexes: 2, chunks: 1000, vectors: 1000, unavailable: 0, complete: true, ready: true }
            : null,
      },
      running: stage === 'reindexing',
      nextServed: true,
      stale: false,
    };
    return {
      projects: base,
      diary: { error: 'DIARY_SECRET_MARKER_DO_NOT_SHOW', code: 'notReady' },
    };
  };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/embedding' && method === 'GET') return makeStatus();
    if (p === '/api/models/assignments' && method === 'GET') {
      return {
        admin: true,
        services: [{
          id: 'embedding',
          model: stage === 'switched' || stage === 'finished' ? 'Synthetic-Embed-V2' : 'Synthetic-Embed-V1',
          state: stage === 'reindexing' || stage === 'ready' ? 'switching' : 'active',
          canChange: true,
          managed: false,
          baseUrl: null,
          options: [
            { model: 'Synthetic-Embed-V2', profile: 'embeddinggemma-2', served: true },
            { model: 'Synthetic-Embed-Unserved', profile: 'nomic-v1', served: false },
          ],
        }],
      };
    }
    if (p === '/api/embedding' && method === 'POST') {
      posts.push(body);
      if (body.action === 'set-next') stage = 'reindexing';
      else if (body.action === 'clear-next') stage = 'idle';
      else if (body.action === 'switch') stage = 'switched';
      else if (body.action === 'rollback') stage = 'idle';
      else if (body.action === 'finish') stage = 'finished';
      return { projects: makeStatus().projects };
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    await d.mount(d.React.createElement(EmbeddingAdminSection));
    await d.settle(120);

    // Diary text must never appear anywhere.
    assert.doesNotMatch(d.text(), /DIARY_SECRET_MARKER|Diary/i, 'UI never displays or claims anything about Diary');
    // Unserved option must not be offered.
    const opts = d.qa('[data-admin-embedding] select option').map((o) => o.value);
    assert.deepEqual(opts, ['Synthetic-Embed-V2'], 'only served embedding options are offered');

    // Start asks confirmation with re-index & weaker-search warning BEFORE posting.
    await d.click(d.q('[data-embedding-start]'));
    await d.settle(50);
    assert.equal(posts.length, 0, 'nothing sent before confirmation');
    const dlgText = d.q('[role="alertdialog"]')?.textContent || '';
    assert.match(dlgText, /read in again/i, 'dialog warns everything searchable is read in again');
    assert.match(dlgText, /weaker/i, 'dialog warns search is weaker until finished');

    // Cancelling sends nothing.
    await d.click(dialogCancelButton(d));
    await d.settle(50);
    assert.equal(posts.length, 0, 'cancel sends nothing');

    // Confirming starts set-next with scope:'projects'.
    await d.click(d.q('[data-embedding-start]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(posts.length, 1);
    assert.deepEqual(posts[0], {
      action: 'set-next',
      scope: 'projects',
      target: { baseUrl: '', model: 'Synthetic-Embed-V2', profile: 'embeddinggemma-2' },
    });

    // Progress shows real server counts (420 of 1,000, 42%) and keeps Switch disabled while ready:false.
    assert.match(d.q('[data-embedding-counts]').textContent, /420.*1,000/);
    assert.match(d.q('[data-embedding-pct]').textContent, /42%/);
    assert.equal(d.q('[data-embedding-switch]').disabled, true, 'switch disabled while not ready');

    // Clear way back while re-indexing: Cancel and keep current -> clear-next.
    await d.click(d.q('[data-embedding-cancel]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(posts[1], { action: 'clear-next', scope: 'projects' });
    assert.equal(d.q('[data-embedding-progress]'), null, 'returned to idle after cancel');

    // Advance to ready -> switch -> rollback -> switch -> finish.
    stage = 'ready';
    await d.click(d.q('[data-admin-embedding] button[aria-label="Refresh"]'));
    await d.settle(120);
    assert.equal(d.q('[data-embedding-switch]').disabled, false, 'switch enabled when ready:true');

    await d.click(d.q('[data-embedding-switch]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(posts[2], { action: 'switch', scope: 'projects' });
    assert.ok(d.q('[data-embedding-previous]'), 'previous model rollback block visible after switch');

    // Roll back
    await d.click(d.q('[data-embedding-rollback]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(posts[3], { action: 'rollback', scope: 'projects' });

    // Switch again and finish
    stage = 'switched';
    await d.click(d.q('[data-admin-embedding] button[aria-label="Refresh"]'));
    await d.settle(120);
    await d.click(d.q('[data-embedding-finish]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(posts[4], { action: 'finish', scope: 'projects' });
    assert.equal(d.q('[data-embedding-previous]'), null, 'previous block cleared after finish');
  });
});

test('10 Embedding (managed): supports service-off and service-switch, never leaks raw server errors', async () => {
  const posts = [];
  let enabled = true;
  let failNext = false;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/embedding' && method === 'GET') {
      return {
        projects: {
          active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: null },
          next: null, previous: null, source: 'saved',
          coverage: { active: { indexes: 1, chunks: 50, vectors: 50, unavailable: 0, complete: true, ready: true }, next: null },
          running: false, nextServed: null, stale: false,
        },
        service: { managed: true, enabled, models: enabled ? [{ model: 'Synthetic-Embed-V1' }] : [], stale: false },
      };
    }
    if (p === '/api/models/assignments' && method === 'GET') {
      return {
        admin: true,
        services: [{
          id: 'embedding', model: 'Synthetic-Embed-V1', state: enabled ? 'active' : 'off',
          canChange: true, managed: true, canTurnOff: enabled,
          options: [{ model: 'Synthetic-Embed-V1', profile: 'nomic-v1', served: true }],
        }],
      };
    }
    if (p === '/api/embedding' && method === 'POST') {
      posts.push(body);
      if (failNext) {
        failNext = false;
        return json({ error: 'RAW_SERVER_TEXT_MUST_NOT_LEAK', code: 'tooManyModels' }, 409);
      }
      if (body.action === 'service-off') enabled = false;
      if (body.action === 'service-switch') enabled = true;
      return { service: { managed: true, enabled, models: enabled ? [{ model: 'Synthetic-Embed-V1' }] : [], stale: false } };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    await d.mount(d.React.createElement(EmbeddingAdminSection));
    await d.settle(120);

    // Turn off asks once then calls service-off
    await d.click(d.q('[data-embedding-off]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(posts[0], { action: 'service-off' });
    assert.match(d.q('[data-embedding-active]').textContent, /Turned off/i);

    // Failure shows plain mapped sentence, never raw server string
    failNext = true;
    await d.click(d.q('[data-embedding-start]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(posts[1], { action: 'service-switch', model: 'Synthetic-Embed-V1', profile: 'nomic-v1' });
    const fb = d.q('[data-embedding-feedback]').textContent;
    assert.doesNotMatch(fb, /RAW_SERVER_TEXT_MUST_NOT_LEAK/);
    assert.match(fb, /two models/i);
  });
});

// ── 11. Search reranker ──────────────────────────────────────────────────────────────────────

test('11 Reranker: toggle, choose, save server-returned value, confirm turn-off & reset', async () => {
  const calls = [];
  let state = {
    enabled: false,
    choice: 'tei',
    source: 'deployment',
    options: [
      { id: 'tei', backend: 'tei', model: 'Synthetic-TEI-Rerank' },
      { id: 'llamacpp:Synthetic-BGE-Rerank', backend: 'llamacpp', model: 'Synthetic-BGE-Rerank' },
    ],
  };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p !== '/api/models/reranker') return undefined;
    calls.push({ method, body });
    if (method === 'GET') return state;
    if (method === 'PUT') {
      state = { ...state, enabled: body.enabled, choice: 'choice' in body ? body.choice : state.choice, source: 'admin' };
      return state;
    }
    if (method === 'DELETE') {
      state = { ...state, enabled: false, choice: 'tei', source: 'deployment' };
      return state;
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { RerankerAdminSection } = await d.ssr('/src/v2/shell/RerankerAdminSection.tsx');
    await d.mount(d.React.createElement(RerankerAdminSection));
    await d.settle(120);

    assert.equal(d.q('[data-reranker-reset]'), null, 'no reset button when using deployment default');
    await d.click(d.q('[data-reranker-switch]'));
    await setSelect(d, d.q('[data-reranker-select]'), 'llamacpp:Synthetic-BGE-Rerank');
    await d.settle(50);
    await d.click(d.q('[data-reranker-save]'));
    await d.settle(100);
    assert.deepEqual(calls.at(-1), { method: 'PUT', body: { enabled: true, choice: 'llamacpp:Synthetic-BGE-Rerank' } });
    assert.ok(d.q('[data-reranker-reset]'), 'reset button appears once source is admin');

    // Turning off asks confirmation before sending PUT
    await d.click(d.q('[data-reranker-switch]'));
    await d.settle(30);
    await d.click(d.q('[data-reranker-save]'));
    await d.settle(50);
    assert.equal(calls.length, 2, 'turn-off waits for confirmation');
    await d.click(dialogConfirmButton(d));
    await d.settle(100);
    assert.deepEqual(calls.at(-1), { method: 'PUT', body: { enabled: false, choice: 'llamacpp:Synthetic-BGE-Rerank' } });

    // Reset asks confirmation then sends DELETE
    await d.click(d.q('[data-reranker-reset]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(100);
    assert.equal(calls.at(-1).method, 'DELETE');
    assert.equal(d.q('[data-reranker-reset]'), null, 'reset button hides again after reset to deployment');
  });
});

test('11 Reranker: turning off an off-list saved choice omits choice key so server preserves it', async () => {
  const puts = [];
  const state = {
    enabled: true,
    choice: 'llamacpp:Retired-Reranker',
    source: 'admin',
    options: [{ id: 'tei', backend: 'tei', model: 'Synthetic-TEI-Rerank' }],
  };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p !== '/api/models/reranker') return undefined;
    if (method === 'GET') return state;
    if (method === 'PUT') {
      puts.push(body);
      return { ...state, enabled: body.enabled };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { RerankerAdminSection } = await d.ssr('/src/v2/shell/RerankerAdminSection.tsx');
    await d.mount(d.React.createElement(RerankerAdminSection));
    await d.settle(120);
    await d.click(d.q('[data-reranker-switch]'));
    await d.settle(30);
    await d.click(d.q('[data-reranker-save]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(100);
    assert.deepEqual(puts, [{ enabled: false }], 'choice key omitted when disabling off-list saved choice');
  });
});

// ── 12. Decision service ─────────────────────────────────────────────────────────────────────

test('12 Decision service: test, save server-returned values, reset, and never send/echo URL credentials', async () => {
  const calls = [];
  let state = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment' };
  let failTest = false;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/assignments') return { admin: true, services: [{ id: 'decision', model: 'laya', state: 'active', canChange: false, models: ['laya', 'kev-0.8b'], deploymentModel: 'laya' }] };
    if (p === '/api/admin/decision-settings') {
      calls.push({ method, path: p, body });
      if (method === 'GET') return state;
      if (method === 'PUT') {
        state = { url: 'http://decision-alt.example:8040', timeoutMs: body.timeoutMs, ...(body.model ? { model: body.model } : {}), source: 'admin' };
        return state;
      }
      if (method === 'DELETE') {
        state = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment' };
        return state;
      }
    }
    if (p === '/api/admin/decision-settings/test' && method === 'POST') {
      calls.push({ method, path: p, body });
      if (failTest) return json({ error: 'RAW_DECISION_DOWN_STRING', errorId: 'notReady' }, 502);
      return { ok: true, message: 'Decision service is ready.', messageId: 'ready' };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { DecisionServiceSection } = await d.ssr('/src/v2/shell/DecisionServiceSection.tsx');
    await d.mount(d.React.createElement(DecisionServiceSection));
    await d.settle(120);

    // URL with embedded username/password is blocked client-side, never sent, never echoed in feedback!
    const beforeCount = calls.length;
    await d.setValue(d.q('[data-decision-url]'), 'http://secretuser:secretpass99@decision-alt.example:8040');
    await d.settle(30);
    await d.click(d.q('[data-decision-test]'));
    await d.settle(50);
    assert.equal(calls.length, beforeCount, 'credential URL must not be sent to test endpoint');
    const fbCred = d.q('[data-decision-feedback]').textContent;
    assert.doesNotMatch(fbCred, /secretuser|secretpass99/, 'credentials must never be echoed in UI feedback');
    assert.match(fbCred, /sign-in details/i);

    // Valid private address: test succeeds, then test fails with mapped 502 sentence (no raw server text)
    await d.setValue(d.q('[data-decision-url]'), 'http://decision-alt.example:8040/');
    await d.setValue(d.q('[data-decision-timeout]'), '800');
    await setSelect(d, d.q('[data-decision-model]'), 'kev-0.8b');
    await d.settle(30);
    await d.click(d.q('[data-decision-test]'));
    await d.settle(100);
    assert.equal(calls.at(-1).path, '/api/admin/decision-settings/test');
    assert.match(d.q('[data-decision-feedback]').textContent, /ready/i);

    failTest = true;
    await d.click(d.q('[data-decision-test]'));
    await d.settle(100);
    const fb502 = d.q('[data-decision-feedback]').textContent;
    assert.doesNotMatch(fb502, /RAW_DECISION_DOWN_STRING/);
    assert.match(fb502, /could not be reached|not ready/i);

    // Save replaces input with server-returned URL (no trailing slash)
    await d.click(d.q('[data-decision-save]'));
    await d.settle(100);
    assert.equal(calls.at(-1).method, 'PUT');
    assert.equal(d.q('[data-decision-url]').value, 'http://decision-alt.example:8040', 'input shows server-returned URL, not typed trailing slash');
    assert.ok(d.q('[data-decision-reset]'), 'reset button appears when source is admin');

    // Reset asks confirmation then sends DELETE
    await d.click(d.q('[data-decision-reset]'));
    await d.settle(50);
    await d.click(dialogConfirmButton(d));
    await d.settle(100);
    assert.equal(calls.at(-1).method, 'DELETE');
    assert.equal(d.q('[data-decision-url]').value, 'http://127.0.0.1:8040');
    assert.equal(d.q('[data-decision-reset]'), null);
  });
});

// ── 15. Allowed routing modes ────────────────────────────────────────────────────────────────

test('15 Allowed routing modes: confirms before turning local off or allowing cloud, saves server-returned list', async () => {
  const puts = [];
  let allowed = ['local'];
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/routing-mode' && method === 'GET') {
      return { enabled: true, mode: 'local', storedMode: 'local', whenSensitive: 'ask', allowed, admin: true, cloud: { providerId: '', fast: '', smart: '', code: '' } };
    }
    if (p === '/api/routing-mode/allowed' && method === 'PUT') {
      puts.push(body);
      allowed = body.allowed;
      return { allowed };
    }
    if (p === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (p === '/api/chat-vault-mirror/preferences') return { enabled: false, available: false };
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(120);

    const box = (m) => d.q(`[data-routing-allowed-mode="${m}"] input[type="checkbox"]`);
    assert.equal(box('local').checked, true);
    assert.equal(box('cloud').checked, false);

    // Allowing cloud triggers confirmation explaining it changes where words are sent
    await d.click(box('cloud'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(50);
    assert.equal(puts.length, 0, 'allowing cloud waits for confirmation');
    const cloudDlg = d.q('[role="alertdialog"]')?.textContent || '';
    assert.match(cloudDlg, /changes where words are sent/i);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(puts[0], { allowed: ['local', 'cloud'] });

    // Turning local off also triggers confirmation explaining it changes where words are sent
    await d.click(box('local'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(50);
    assert.equal(puts.length, 1, 'turning local off waits for confirmation');
    const localOffDlg = d.q('[role="alertdialog"]')?.textContent || '';
    assert.match(localOffDlg, /changes where words are sent/i);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(puts[1], { allowed: ['cloud'] });

    // Unchecking the last remaining mode blocks saving
    await d.click(box('cloud'));
    await d.settle(30);
    assert.equal(d.q('[data-routing-allowed-save]').disabled, true, 'cannot save empty allowed list');
  });
});

// ── Error mapping, double-click guard, credential stripping & edge states ─────────────────────

test('Piece C edge states: double-click guard, credential stripping, empty reranker, machine decision source, error mapping', async () => {
  const api = await server.ssrLoadModule('/src/v2/data/admin-services-api.ts');
  assert.equal(api.hasUrlCredentials('http://user:pass@127.0.0.1:8040'), true);
  assert.equal(api.hasUrlCredentials('http://127.0.0.1:8040'), false);
  assert.equal(api.stripUrlCredentials('http://user:pass@127.0.0.1:8040/secret'), 'http://127.0.0.1:8040');
  assert.equal(api.routingChangeImpact(['local'], ['local', 'cloud']), 'cloudOn');
  assert.equal(api.routingChangeImpact(['local', 'cloud'], ['cloud']), 'localOff');
  assert.equal(api.routingChangeImpact(['local'], ['cloud']), 'localOffAndCloudOn');
  assert.equal(api.routingChangeImpact(['local', 'cloud'], ['local']), 'none');

  // Double-click guard + empty reranker + machine source
  let resolvePost;
  let postCount = 0;
  const handler = (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/reranker' && method === 'GET') {
      return { enabled: false, choice: null, source: 'deployment', options: [] };
    }
    if (p === '/api/admin/decision-settings' && method === 'GET') {
      return { url: 'http://decision-machine.example:8040', timeoutMs: 1500, source: 'machine' };
    }
    if (p === '/api/models/assignments') return { admin: true, services: [] };
    if (p === '/api/routing-mode' && method === 'GET') {
      return { enabled: true, mode: 'local', storedMode: 'local', whenSensitive: 'ask', allowed: ['local', 'cloud'], admin: true, cloud: { providerId: '', fast: '', smart: '', code: '' } };
    }
    if (p === '/api/routing-mode/allowed' && method === 'PUT') {
      postCount += 1;
      return new Promise((resolve) => { resolvePost = () => resolve(json({ allowed: ['local'] })); });
    }
    if (p === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (p === '/api/chat-vault-mirror/preferences') return { enabled: false, available: false };
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { RerankerAdminSection } = await d.ssr('/src/v2/shell/RerankerAdminSection.tsx');
    await d.mount(d.React.createElement(RerankerAdminSection));
    await d.settle(100);
    assert.match(d.text(), /No reranker models are available/i);
    assert.equal(d.q('[data-reranker-switch]').disabled, true, 'cannot enable reranker when no options exist');

    const { DecisionServiceSection } = await d.ssr('/src/v2/shell/DecisionServiceSection.tsx');
    await d.mount(d.React.createElement(DecisionServiceSection));
    await d.settle(100);
    assert.match(d.q('[data-decision-source]').textContent, /inference machine/i);

    const { PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(100);
    // Restricting cloud -> local saves without confirmation; rapid double-click must only send once!
    await d.click(d.q('[data-routing-allowed-mode="cloud"] input[type="checkbox"]'));
    await d.settle(30);
    const saveBtn = d.q('[data-routing-allowed-save]');
    await d.click(saveBtn);
    await d.click(saveBtn);
    assert.equal(postCount, 1, 'rapid double-click sends only one PUT');
    resolvePost();
    await d.settle(100);
  });
});

// ── i18n: all 9 languages complete, zero em dashes ───────────────────────────────────────────

test('Piece C i18n: all 9 languages define all Piece C keys with zero em dashes', () => {
  const dir = path.join(ROOT, 'src', 'v2', 'i18n', 'settings');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const prefixes = ['settings.admin.', 'settings.embed.', 'settings.reranker.', 'settings.decision.', 'settings.routingAllowed.'];
  const extract = (file) => {
    const text = fs.readFileSync(path.join(dir, `${file}.ts`), 'utf8');
    const entries = new Map();
    for (const m of text.matchAll(/"([^"]+)":\s*"((?:[^"\\]|\\.)*)"/g)) {
      if (prefixes.some((p) => m[1].startsWith(p))) entries.set(m[1], m[2]);
    }
    return entries;
  };
  const base = extract('en-GB');
  assert.ok(base.size >= 100, `expected Piece C keys in en-GB (got ${base.size})`);
  for (const loc of locales) {
    const map = extract(loc);
    for (const [k, v] of base) {
      assert.ok(map.has(k), `${loc} missing key ${k}`);
      assert.doesNotMatch(map.get(k), /\u2014/, `${loc} ${k} must not contain an em dash`);
      const baseVars = [...v.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();
      const locVars = [...map.get(k).matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();
      assert.deepEqual(locVars, baseVars, `${loc} ${k} placeholder mismatch`);
    }
  }
});
