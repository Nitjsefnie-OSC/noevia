'use strict';
// A83 Piece C tests: Settings admin controls (10 embedding, 11 reranker, 12 decision service, 15 allowed routing modes).
// Includes all 10 reviewer adversarial scenarios + static proof that web/src never calls service-switch or service-off.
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

function walkFiles(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkFiles(full, out);
    else if (/\.(ts|tsx|js|jsx|cjs|mjs)$/.test(entry.name)) out.push(full);
  }
  return out;
}

// ── Static guard (Decision 1): zero service-switch or service-off calls anywhere in web/src ──

test('Attack 1 (static): no call to service-switch or service-off anywhere in web/src', () => {
  const files = walkFiles(path.join(ROOT, 'src'));
  assert.ok(files.length > 50, 'expected web/src files to be scanned');
  const hits = [];
  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    if (/['"`]service-(switch|off)['"`]/.test(text)) {
      hits.push(path.relative(ROOT, file));
    }
  }
  assert.deepEqual(hits, [], `service-switch / service-off must not appear anywhere in web/src: ${hits.join(', ')}`);
});

// ── Attack 9: Non-admin gating: zero controls and zero admin requests ────────────────────────

test('Attack 9 (admin guard): member sees none of 10/11/12/15 and triggers zero admin API calls', async () => {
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

// ── Attack 1: Managed embedding service is read-only with exact Diary sentence ───────────────

test('Attack 1 (10 Embedding managed): read-only active model + answering state + Diary sentence; NO switch or Turn off', async () => {
  const posts = [];
  let serviceStale = false;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/embedding' && method === 'POST') { posts.push(body); return json(409, { error: 'should never post' }); }
    if (p === '/api/embedding' && method === 'GET') {
      return {
        projects: {
          active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: null },
          next: null, previous: null, source: 'saved',
          coverage: { active: { indexes: 2, chunks: 100, vectors: 100, unavailable: 0, complete: true, ready: true }, next: null },
          running: false, nextServed: null, stale: false,
        },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1' }, error: 'RAW_DIARY_SECRET' },
        service: { managed: true, enabled: true, models: [{ model: 'Synthetic-Embed-V1' }], stale: serviceStale },
      };
    }
    if (p === '/api/models/assignments' && method === 'GET') {
      return {
        admin: true,
        services: [{
          id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: true, canTurnOff: true, baseUrl: null,
          options: [
            { model: 'Synthetic-Embed-V1', profile: 'nomic-v1', served: true },
            { model: 'Synthetic-Embed-V2', profile: 'embeddinggemma-2', served: true },
          ],
        }],
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    await d.mount(d.React.createElement(EmbeddingAdminSection));
    await d.settle(120);

    assert.match(d.q('[data-embedding-active]').textContent, /Synthetic-Embed-V1/);
    assert.match(d.q('[data-embedding-state]').textContent, /Answering/i);
    assert.equal(
      d.q('[data-embedding-managed-note]').textContent.trim(),
      "Your Diary searches with this model too, so it can't be changed here.",
      'exact Diary-shared sentence required on managed service',
    );
    assert.equal(d.q('[data-embedding-start]'), null, 'managed service offers NO choose/switch button');
    assert.equal(d.q('[data-embedding-select]'), null, 'managed service offers NO model picker');
    assert.equal(d.q('[data-embedding-off]'), null, 'Turn off is gone entirely');
    assert.ok(!d.w.document.body.textContent.includes('RAW_DIARY_SECRET'), 'Diary half discarded');

    // When service stops answering (stale: true), badge reports Not answering
    serviceStale = true;
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(80);
    assert.match(d.q('[data-embedding-state]').textContent, /Not answering/i);
  });
  assert.deepEqual(posts, [], 'managed embedding view issues zero POSTs');
});

// ── Attack 4: External embedding address (scope: projects, truly without Diary) ──────────────

test('Attack 4 (10 Embedding external): scope:projects only, warns before start, real progress, cancel/switch/rollback/finish, ignores Diary', async () => {
  const posts = [];
  const EXT_URL = 'http://embed-ext.example:8080/v1';
  let stage = 'idle'; // idle -> reindexing -> ready -> switched -> finished
  const makeStatus = () => {
    const base = {
      active: { profile: 'nomic-v1', model: stage === 'switched' || stage === 'finished' ? 'Synthetic-Embed-V2' : 'Synthetic-Embed-V1', baseUrl: EXT_URL },
      next: stage === 'reindexing' || stage === 'ready' ? { profile: 'embeddinggemma-2', model: 'Synthetic-Embed-V2', baseUrl: EXT_URL } : null,
      previous: stage === 'switched' ? { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL } : null,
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
      nextHeld: null,
      lastPass: null,
      stale: false,
    };
    return { projects: base, diary: { error: 'DIARY_SECRET_MARKER_DO_NOT_SHOW', code: 'notReady' } };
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
          baseUrl: EXT_URL,
          options: [
            { model: 'Synthetic-Embed-V1', profile: 'nomic-v1', served: true },
            { model: 'Synthetic-Embed-V2', profile: 'embeddinggemma-2', served: true },
            { model: 'Synthetic-Unserved', profile: 'other', served: false },
          ],
        }],
      };
    }
    if (p === '/api/embedding' && method === 'POST') {
      posts.push(body);
      assert.equal(body.scope, 'projects', `every embedding action must pass scope:projects, got ${JSON.stringify(body)}`);
      assert.notEqual(body.action, 'service-switch');
      assert.notEqual(body.action, 'service-off');
      if (body.action === 'set-next') { stage = 'reindexing'; return { projects: makeStatus().projects }; }
      if (body.action === 'clear-next') { stage = 'idle'; return { projects: makeStatus().projects }; }
      if (body.action === 'switch') { stage = 'switched'; return { projects: makeStatus().projects }; }
      if (body.action === 'rollback') { stage = 'idle'; return { projects: makeStatus().projects }; }
      if (body.action === 'finish') { stage = 'finished'; return { projects: makeStatus().projects }; }
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    await d.mount(d.React.createElement(EmbeddingAdminSection));
    await d.settle(120);

    assert.ok(!d.w.document.body.textContent.includes('DIARY_SECRET_MARKER_DO_NOT_SHOW'), 'Diary half must never be rendered');
    assert.equal(d.q('[data-embedding-off]'), null, 'no Turn off button even on external address');

    // Attack 2a: active model and unserved model must NOT be offered in the picker
    const optionValues = d.qa('[data-embedding-select] option').map((o) => o.value);
    assert.deepEqual(optionValues, ['Synthetic-Embed-V2'], 'active model and unserved models excluded from picker');

    // Click Choose next model -> opens warning dialog BEFORE sending POST
    await d.click(d.q('[data-embedding-start]'));
    await d.settle(40);
    assert.equal(posts.length, 0, 'must ask confirmation before posting set-next');
    const dlg = d.q('[role="alertdialog"]');
    assert.ok(dlg, 'confirmation dialog opened');
    assert.match(dlg.textContent, /read in again/i, 'dialog warns everything searchable is read in again');
    assert.match(dlg.textContent, /weaker/i, 'dialog warns search is weaker until done');

    // Confirm -> POSTs set-next with scope:projects + external baseUrl
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(posts.length, 1);
    assert.equal(posts[0].action, 'set-next');
    assert.equal(posts[0].scope, 'projects');
    assert.equal(posts[0].target.baseUrl, EXT_URL);
    assert.equal(posts[0].target.model, 'Synthetic-Embed-V2');

    // Shows real server progress (42%) and Switch disabled until ready
    assert.match(d.q('[data-embedding-pct]').textContent, /42/);
    assert.match(d.q('[data-embedding-counts]').textContent, /420.*1,000.*2 indexes/);
    assert.equal(d.q('[data-embedding-switch]').disabled, true, 'switch disabled while not ready');

    // Cancel re-indexing returns to idle
    await d.click(d.q('[data-embedding-cancel]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(posts[1].action, 'clear-next');
    assert.equal(posts[1].scope, 'projects');
    assert.equal(d.q('[data-embedding-progress]'), null);

    // Start again, mark ready, switch -> rollback -> switch -> finish
    await d.click(d.q('[data-embedding-start]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    stage = 'ready';
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(120);
    assert.equal(d.q('[data-embedding-switch]').disabled, false, 'switch enabled once ready');

    await d.click(d.q('[data-embedding-switch]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.ok(d.q('[data-embedding-previous]'), 'previous model rollback panel shown');

    // Roll back
    await d.click(d.q('[data-embedding-rollback]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(posts.at(-1).action, 'rollback');
    assert.match(d.q('[data-embedding-active]').textContent, /Synthetic-Embed-V1/);

    // Switch and finish
    stage = 'switched';
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(120);
    await d.click(d.q('[data-embedding-finish]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(posts.at(-1).action, 'finish');
    assert.equal(d.q('[data-embedding-previous]'), null);
  });
});

// ── Attack 2 & Attack 3: Never 100% before ready, stalled/held/lastPass, connection lost ─────

test('Attacks 2 & 3 (10 Embedding): never 100% before ready; stalled/held/lastPass plain sentences; lost connection reported while polling & Cancel stay alive', async () => {
  const EXT_URL = 'http://embed-ext.example:8080/v1';
  let mode = 'near100'; // near100 | held | lastPass | fail500 | recovered
  let gets = 0;
  const handler = (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/embedding' && method === 'GET') {
      gets += 1;
      if (mode === 'fail500') return json(503, { error: 'RAW_SERVER_503_DO_NOT_ECHO' });
      return {
        projects: {
          active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL },
          next: { profile: 'embeddinggemma-2', model: 'Synthetic-Embed-V2', baseUrl: EXT_URL },
          previous: null,
          source: 'saved',
          coverage: {
            active: { indexes: 1, chunks: 1000, vectors: 1000, unavailable: 0, complete: true, ready: true },
            next: mode === 'recovered'
              ? { indexes: 1, chunks: 1000, vectors: 1000, unavailable: 0, complete: true, ready: true }
              : { indexes: 1, chunks: 1000, vectors: 999, unavailable: 0, complete: false, ready: false },
          },
          running: false,
          nextServed: mode === 'held' ? false : true,
          nextHeld: mode === 'held' ? { code: 'modelNotServed', error: 'RAW_HELD_INTERNAL_TEXT' } : null,
          lastPass: mode === 'lastPass' ? { at: 1, embedded: 10, failed: 2, refused: 0, error: 'RAW_LAST_PASS_STACK', aborted: false } : null,
          stale: false,
        },
      };
    }
    if (p === '/api/models/assignments' && method === 'GET') {
      return {
        admin: true,
        services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'switching', canChange: true, managed: false, baseUrl: EXT_URL, options: [] }],
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    await d.mount(d.React.createElement(EmbeddingAdminSection));
    await d.settle(120);

    // Attack 2b: 999/1000 with ready:false MUST show 99%, never 100%, and stalled sentence!
    assert.match(d.q('[data-embedding-pct]').textContent, /99/);
    assert.doesNotMatch(d.q('[data-embedding-pct]').textContent, /100/);
    assert.equal(d.q('[data-embedding-switch]').disabled, true);
    assert.ok(d.q('[data-embedding-stalled]'), 'stalled state gets a plain sentence');

    // Attack 2c: nextHeld shows plain sentence, never raw server error
    mode = 'held';
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(120);
    assert.ok(d.q('[data-embedding-held]'), 'held state gets a plain sentence');
    assert.ok(!d.w.document.body.textContent.includes('RAW_HELD_INTERNAL_TEXT'), 'raw held error never echoed');

    // Attack 2d: lastPass error shows plain sentence, never raw server error
    mode = 'lastPass';
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(120);
    assert.ok(d.q('[data-embedding-last-pass]'), 'lastPass error gets a plain sentence');
    assert.ok(!d.w.document.body.textContent.includes('RAW_LAST_PASS_STACK'), 'raw lastPass error never echoed');

    // Attack 3: server goes away (503) mid-flight -> keeps last progress, shows connection-lost banner, Cancel stays enabled, recovers cleanly!
    mode = 'fail500';
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(120);
    assert.ok(d.q('[data-embedding-connection-lost]'), 'lost connection is shown instead of swallowed');
    assert.ok(d.q('[data-embedding-progress]'), 'last known progress stays visible while disconnected');
    assert.equal(d.q('[data-embedding-cancel]').disabled, false, 'Cancel stays available while disconnected');
    assert.ok(!d.w.document.body.textContent.includes('RAW_SERVER_503_DO_NOT_ECHO'), 'raw 503 error never echoed');

    // Server answers again with ready: true -> connection-lost clears, 100% now shown, Switch enabled!
    const getsBefore = gets;
    mode = 'recovered';
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(120);
    assert.ok(gets > getsBefore);
    assert.equal(d.q('[data-embedding-connection-lost]'), null, 'connection-lost clears on next good answer');
    assert.match(d.q('[data-embedding-pct]').textContent, /100/);
    assert.equal(d.q('[data-embedding-switch]').disabled, false);
  });
});

// ── Attacks 7 & 8: Search reranker (clean choice:null initial state, save, off-list preserve, reset) ──

test('Attacks 7 & 8 (11 Reranker): choice:null is NOT dirty on load; toggle, save, off-list preservation, reset', async () => {
  const calls = [];
  let state = {
    enabled: false,
    choice: null,
    source: 'deployment',
    options: [
      { id: 'tei', backend: 'tei', model: 'Synthetic-TEI-Reranker' },
      { id: 'llamacpp:Synthetic-BGE', backend: 'llamacpp', model: 'Synthetic-BGE' },
    ],
  };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/reranker' && method === 'GET') return state;
    if (p === '/api/models/reranker' && method === 'PUT') {
      calls.push({ method, body });
      state = { ...state, enabled: !!body.enabled, choice: 'choice' in body ? body.choice : state.choice, source: 'admin' };
      return state;
    }
    if (p === '/api/models/reranker' && method === 'DELETE') {
      calls.push({ method });
      state = { ...state, enabled: false, choice: null, source: 'deployment' };
      return state;
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { RerankerAdminSection } = await d.ssr('/src/v2/shell/RerankerAdminSection.tsx');
    await d.mount(d.React.createElement(RerankerAdminSection));
    await d.settle(120);

    // Attack 8: choice: null with options present MUST NOT be dirty on initial load!
    assert.equal(d.q('[data-reranker-save]').disabled, true, 'nothing changed on load -> Save must be disabled');
    assert.equal(d.q('[data-reranker-reset]'), null, 'reset hidden when source is deployment');

    // Turn on -> auto-selects first option, now dirty, pick BGE and save
    await d.click(d.q('[data-reranker-switch]'));
    await d.settle(40);
    assert.equal(d.q('[data-reranker-save]').disabled, false, 'Save enabled after user toggles switch');
    await setSelect(d, d.q('[data-reranker-select]'), 'llamacpp:Synthetic-BGE');
    await d.click(d.q('[data-reranker-save]'));
    await d.settle(120);
    assert.deepEqual(calls[0], { method: 'PUT', body: { enabled: true, choice: 'llamacpp:Synthetic-BGE' } });
    assert.ok(d.q('[data-reranker-reset]'), 'reset appears once source is admin');

    // Attack 7: Reset calls DELETE and returns to deployment default
    await d.click(d.q('[data-reranker-reset]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(calls[1].method, 'DELETE');
    assert.equal(d.q('[data-reranker-reset]'), null);
    assert.match(d.q('[data-reranker-source]').textContent, /server default/i);
  });
});

test('Attack 8b (11 Reranker): turning off an off-list saved choice omits choice key so server preserves it', async () => {
  const puts = [];
  const state = {
    enabled: true,
    choice: 'llamacpp:Unloaded-Reranker',
    source: 'admin',
    options: [{ id: 'tei', backend: 'tei', model: 'Synthetic-TEI-Reranker' }],
  };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/reranker' && method === 'GET') return state;
    if (p === '/api/models/reranker' && method === 'PUT') {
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
    await d.settle(40);
    await d.click(d.q('[data-reranker-save]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);

    assert.equal(puts.length, 1);
    assert.equal(puts[0].enabled, false);
    assert.equal('choice' in puts[0], false, 'off-list saved choice must be omitted when disabling');
  });
});

// ── Attacks 6, 7 & 10: Decision service (machine locked, dishonest save, reset, credential guard) ──

test('Attacks 6, 7 & 10 (12 Decision service): machine address non-editable; saved only if server echoed it; credentials blocked; reset works', async () => {
  const calls = [];
  let state = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment' };
  let serverOverrideUrl = null;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/assignments' && method === 'GET') {
      return { admin: true, services: [{ id: 'decision', model: 'Synthetic-Decision-Fast', state: 'active', canChange: false, models: ['Synthetic-Decision-Fast', 'Synthetic-Decision-Standard'], deploymentModel: 'Synthetic-Decision-Fast' }] };
    }
    if (p === '/api/admin/decision-settings' && method === 'GET') return state;
    if (p === '/api/admin/decision-settings/test' && method === 'POST') {
      calls.push({ p, method, body });
      if (body.url.includes('unreachable')) return json(502, { error: 'RAW_502_INTERNAL_MSG', errorId: 'notReady' });
      return { ok: true, message: 'Decision service is ready.', messageId: 'ready' };
    }
    if (p === '/api/admin/decision-settings' && method === 'PUT') {
      calls.push({ p, method, body });
      if (serverOverrideUrl) {
        state = { url: serverOverrideUrl, timeoutMs: body.timeoutMs, ...(body.model ? { model: body.model } : {}), source: 'machine' };
        return state;
      }
      state = { url: body.url, timeoutMs: body.timeoutMs, ...(body.model ? { model: body.model } : {}), source: 'admin' };
      return state;
    }
    if (p === '/api/admin/decision-settings' && method === 'DELETE') {
      calls.push({ p, method });
      state = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment' };
      return state;
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { DecisionServiceSection } = await d.ssr('/src/v2/shell/DecisionServiceSection.tsx');
    await d.mount(d.React.createElement(DecisionServiceSection));
    await d.settle(120);

    // Attack 10: URL with credentials blocked client-side (zero network, zero echo)
    const secretUrl = 'http://alice:super-secret-pw@decision-alt.example:8040';
    await d.setValue(d.q('[data-decision-url]'), secretUrl);
    await d.click(d.q('[data-decision-test]'));
    await d.settle(60);
    assert.equal(calls.length, 0, 'URL with credentials must NEVER be sent to server');
    assert.ok(!d.q('[data-decision-feedback]').textContent.includes('super-secret-pw'), 'secret never echoed');

    // Valid test mentions /health only & no inference
    await d.setValue(d.q('[data-decision-url]'), 'http://decision-alt.example:8040');
    await d.setValue(d.q('[data-decision-timeout]'), '850');
    await setSelect(d, d.q('[data-decision-model]'), 'Synthetic-Decision-Standard');
    await d.click(d.q('[data-decision-test]'));
    await d.settle(100);
    assert.match(d.q('[data-decision-feedback]').textContent, /ready.*\/health/i);

    // Save when server returns what was typed -> says saved
    await d.click(d.q('[data-decision-save]'));
    await d.settle(120);
    assert.match(d.q('[data-decision-feedback]').textContent, /saved/i);
    assert.ok(d.q('[data-decision-reset]'));

    // Attack 6a: Concurrent machine override during PUT -> server returns machine URL instead of typed URL -> MUST NOT say "saved"!
    serverOverrideUrl = 'http://decision-machine.example:8040';
    await d.setValue(d.q('[data-decision-url]'), 'http://decision-other.example:8040');
    await d.click(d.q('[data-decision-save]'));
    await d.settle(120);
    assert.equal(d.q('[data-decision-url]').value, 'http://decision-machine.example:8040');
    assert.doesNotMatch(d.q('[data-decision-feedback]').textContent, /settings saved/i, 'must NOT claim saved when server returned a different URL');
    assert.match(d.q('[data-decision-feedback]').textContent, /different setting/i);

    // Attack 6b: Now source === 'machine' -> URL input is disabled/read-only with one-sentence explanation!
    assert.equal(d.q('[data-decision-url]').disabled, true, 'machine-supplied address must not be editable');
    assert.ok(d.q('[data-decision-machine-note]'), 'shows one sentence explaining why address cannot be edited');
    assert.match(d.q('[data-decision-machine-note]').textContent, /inference machine/i);

    // Attack 7: Reset when source === 'admin'
    serverOverrideUrl = null;
    state = { url: 'http://decision-alt.example:8040', timeoutMs: 850, source: 'admin' };
    await d.mount(d.React.createElement(DecisionServiceSection, { key: 'reset-check' }));
    await d.settle(120);
    await d.click(d.q('[data-decision-reset]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(d.q('[data-decision-url]').value, 'http://127.0.0.1:8040');
    assert.equal(d.q('[data-decision-reset]'), null);
  });
});

// ── Attack 5: Allowed routing modes (exact Local copy, fallback-to-local in PrivacyPane, confirm) ──

test('Attack 5 (15 Allowed routing modes): accurate Local copy, disallowing current mode falls back visibly to Local, confirms on cloud/local-off, blocks empty', async () => {
  const puts = [];
  let allowed = ['local', 'hybrid', 'cloud'];
  let storedMode = 'cloud';
  const routingReply = () => ({
    enabled: true,
    mode: allowed.includes(storedMode) ? storedMode : 'local',
    storedMode,
    whenSensitive: 'ask',
    allowed,
    admin: true,
    cloud: { providerId: 'openai', fast: 'gpt', smart: 'gpt', code: 'gpt' },
  });
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/routing-mode' && method === 'GET') return routingReply();
    if (p === '/api/routing-mode/allowed' && method === 'PUT') {
      puts.push(body);
      allowed = body.allowed;
      return { allowed };
    }
    if (p === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (p === '/api/chat-vault-mirror/preferences') return { enabled: false, available: false };
    if (p === '/api/providers') return { providers: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(140);

    // Exact Local copy
    assert.match(
      d.q('[data-routing-allowed-mode="local"]').textContent,
      /Auto keeps chats on this server\. A cloud model you pick yourself still goes out\./,
    );

    // Disallowing 'cloud' while storedMode is 'cloud' saves without needing cloud-allow prompt,
    // AND PrivacyPane immediately selects Local (never 0 radios selected) + shows fallback explanation!
    await d.click(d.q('[data-routing-allowed-mode="cloud"] input'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(140);
    assert.deepEqual(puts[0], { allowed: ['local', 'hybrid'] });
    const radios = d.qa('[role="radiogroup"]')[0].querySelectorAll('[role="radio"]');
    const checkedLabels = [...radios].filter((r) => r.getAttribute('aria-checked') === 'true').map((r) => r.textContent.trim());
    assert.deepEqual(checkedLabels, ['Local'], 'disallowing current mode must show Local selected (never 0 selected)');
    assert.ok(d.q('[data-routing-fallback]'), 'shows fallback explanation that Auto now uses Local');
    assert.match(d.q('[data-routing-fallback]').textContent, /Cloud.*Local/i);

    // Re-allowing cloud -> requires confirmation explaining it changes where words are sent
    await d.click(d.q('[data-routing-allowed-mode="cloud"] input'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(40);
    assert.equal(puts.length, 1, 'must confirm before allowing cloud');
    assert.match(d.q('[role="alertdialog"]').textContent, /changes where words are sent/i);
    await d.click(dialogCancelButton(d));
    await d.settle(40);

    // Untick cloud back, then untick local -> confirms before turning local off
    await d.click(d.q('[data-routing-allowed-mode="cloud"] input'));
    await d.click(d.q('[data-routing-allowed-mode="local"] input'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(40);
    assert.equal(puts.length, 1, 'must confirm before turning local off');
    assert.match(d.q('[role="alertdialog"]').textContent, /changes where words are sent/i);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.deepEqual(puts[1], { allowed: ['hybrid'] });

    // Untick last remaining mode -> Save disabled & warning shown
    await d.click(d.q('[data-routing-allowed-mode="hybrid"] input'));
    await d.settle(30);
    assert.equal(d.q('[data-routing-allowed-save]').disabled, true);
    assert.match(d.w.document.body.textContent, /at least one routing mode/i);
  });
});

// ── Edge states & pure helpers ───────────────────────────────────────────────────────────────

test('Piece C edge states: double-click guard, credential stripping, progress cap, active filter, i18n zero em dashes', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const api = await d.ssr('/src/v2/data/admin-services-api.ts');
    assert.equal(api.hasUrlCredentials('http://user:pass@host.example:8040'), true);
    assert.equal(api.hasUrlCredentials('http://token@host.example:8040'), true);
    assert.equal(api.hasUrlCredentials('http://u:p@bad host'), true);
    assert.equal(api.hasUrlCredentials('http://127.0.0.1:8040'), false);
    assert.equal(api.stripUrlCredentials('http://user:secret@host.example:8040/path'), 'http://host.example:8040');

    assert.equal(api.embeddingProgressPct({ indexes: 1, chunks: 1000, vectors: 999, unavailable: 0, complete: false, ready: false }), 99);
    assert.equal(api.embeddingProgressPct({ indexes: 1, chunks: 1000, vectors: 1000, unavailable: 1, complete: false, ready: false }), 99);
    assert.equal(api.embeddingProgressPct({ indexes: 1, chunks: 1000, vectors: 1000, unavailable: 0, complete: true, ready: true }), 100);

    const opts = api.embeddingServedOptions({
      id: 'embedding', model: 'A', state: 'active', canChange: true,
      options: [
        { model: 'A', profile: 'p1', served: true },
        { model: 'B', profile: 'p2', served: true },
        { model: 'C', profile: 'p3', served: false },
      ],
    }, 'A');
    assert.deepEqual(opts, [{ model: 'B', profile: 'p2' }]);

    assert.equal(api.decisionMatchesSubmitted(
      { url: 'http://decision-alt.example:8040/', timeoutMs: 900, model: '' },
      { url: 'http://decision-alt.example:8040', timeoutMs: 900, model: '', source: 'admin' },
    ), true);
    assert.equal(api.decisionMatchesSubmitted(
      { url: 'http://decision-alt.example:8040', timeoutMs: 900, model: '' },
      { url: 'http://decision-machine.example:8040', timeoutMs: 900, model: '', source: 'machine' },
    ), false);
  });

  // Double-click guard: two clicks while PUT is pending produce exactly 1 POST/PUT
  let putCount = 0;
  let releasePut = null;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/reranker' && method === 'GET') {
      return { enabled: false, choice: 'tei', source: 'deployment', options: [{ id: 'tei', backend: 'tei', model: 'Synthetic-TEI' }] };
    }
    if (p === '/api/models/reranker' && method === 'PUT') {
      putCount += 1;
      return new Promise((resolve) => {
        releasePut = () => resolve({ enabled: body.enabled, choice: body.choice, source: 'admin', options: [{ id: 'tei', backend: 'tei', model: 'Synthetic-TEI' }] });
      });
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { RerankerAdminSection } = await d.ssr('/src/v2/shell/RerankerAdminSection.tsx');
    await d.mount(d.React.createElement(RerankerAdminSection));
    await d.settle(120);
    await d.click(d.q('[data-reranker-switch]'));
    await d.settle(30);
    const saveBtn = d.q('[data-reranker-save]');
    saveBtn.click();
    saveBtn.click();
    await d.settle(40);
    assert.equal(putCount, 1, 'double-click guard prevents duplicate in-flight writes');
    releasePut();
    await d.settle(100);
  });

  // All 9 locales have all Piece C keys with zero em dashes
  const dir = path.join(ROOT, 'src/v2/i18n/settings');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const prefixes = ['settings.admin.', 'settings.embed.', 'settings.reranker.', 'settings.decision.', 'settings.routingAllowed.', 'settings.privacy.modeFallback'];
  const extract = (loc) => {
    const text = fs.readFileSync(path.join(dir, `${loc}.ts`), 'utf8');
    const out = new Map();
    for (const line of text.split('\n')) {
      const m = /^\s*"([^"]+)":\s*"((?:\\.|[^"\\])*)",?$/.exec(line);
      if (m && prefixes.some((p) => m[1].startsWith(p))) out.set(m[1], m[2]);
    }
    return out;
  };
  const en = extract('en-GB');
  assert.ok(en.size >= 145, `expected >= 145 Piece C keys in en-GB, found ${en.size}`);
  for (const loc of locales) {
    const map = extract(loc);
    for (const key of en.keys()) {
      assert.ok(map.has(key), `${loc} missing key ${key}`);
      assert.ok(!map.get(key).includes('—'), `${loc} key ${key} must not contain an em dash`);
    }
  }
});
