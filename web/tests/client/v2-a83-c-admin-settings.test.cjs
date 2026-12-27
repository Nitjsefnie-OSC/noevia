'use strict';
// A83 Piece C tests: Settings admin controls (10 read-only embedding, 11 reranker, 12 decision service, 15 allowed routing modes).
// Includes all Round 1 & Round 2 reviewer proofs + static proof that web/src never sends POST /api/embedding.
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

// ── Static guard (Round 2 Decision 1): ZERO POST to /api/embedding anywhere in web/src ───────

test('Static guard: no POST to /api/embedding and no service-switch/service-off anywhere in web/src', () => {
  const files = walkFiles(path.join(ROOT, 'src'));
  assert.ok(files.length > 50, 'expected web/src files to be scanned');
  const postHits = [];
  const serviceActionHits = [];
  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    if (/['"`]service-(switch|off)['"`]/.test(text)) {
      serviceActionHits.push(path.relative(ROOT, file));
    }
    // Check any call referencing /api/embedding with a write method nearby
    const re = /\/api\/embedding/g;
    let match;
    while ((match = re.exec(text)) !== null) {
      const windowText = text.slice(Math.max(0, match.index - 80), Math.min(text.length, match.index + 240));
      if (/method\s*:\s*['"`](POST|PUT|PATCH|DELETE)['"`]/i.test(windowText)) {
        postHits.push(path.relative(ROOT, file));
        break;
      }
    }
  }
  assert.deepEqual(serviceActionHits, [], `service-switch / service-off must not appear anywhere in web/src: ${serviceActionHits.join(', ')}`);
  assert.deepEqual(postHits, [], `POST /api/embedding must not appear anywhere in web/src: ${postHits.join(', ')}`);
  assert.equal(fs.existsSync(path.join(ROOT, 'src/v2/data/server-job.ts')), false, 'server-job.ts must not be shipped unused in this PR');
});

// ── Non-admin gating: zero controls and zero admin requests ──────────────────────────────────

test('Admin guard: member sees none of 10/11/12/15 and triggers zero admin API calls', async () => {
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

// ── Round 2 Proofs 1A..1D & 2: Read-only embedding (always read-only, truthful one sentence) ──

test('Round 2 proofs (10 Embedding): ALWAYS read-only; Diary-shared sentence ONLY when server says Diary uses the same address', async () => {
  const SHARED_URL = 'http://embed-shared.example:8080/v1';
  const EXT_URL = 'http://embed-ext.example:8080/v1';
  const OTHER_URL = 'http://diary-embed.example:8080/v1';
  const DIARY_SENTENCE = "Your Diary searches with this model too, so it can't be changed here.";
  const GENERIC_SENTENCE = "It can't be changed here yet.";

  const scenarios = [
    {
      name: 'R2-1B: same address on projects & Diary (managed or external) -> Diary sentence, read-only',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: SHARED_URL } },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: `${SHARED_URL}/` } },
        service: { managed: true, enabled: true, stale: false },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: true, baseUrl: SHARED_URL }] },
      expectedNote: DIARY_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'R2-1B-ext: external address shared with Diary by hand (service absent, managed:false) -> Diary sentence, read-only',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL } },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: 'http://embed-ext.example:8080' } },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: false, baseUrl: EXT_URL }] },
      expectedNote: DIARY_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'R2-2: Diary notConfigured -> generic read-only sentence (NEVER claims Diary searches with this model)',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: SHARED_URL } },
        diary: { error: 'The Diary sidecar is not configured.', code: 'notConfigured' },
        service: { managed: true, enabled: true, stale: false },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: true, baseUrl: SHARED_URL }] },
      expectedNote: GENERIC_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'R2-1A: assignments 503 + service absent + no Diary address -> read-only, generic sentence',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL } },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: null } },
      },
      assignStatus: 503,
      expectedNote: GENERIC_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'R2-1C: Diary unreachable/errored -> read-only, generic sentence, raw Diary error never shown',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL } },
        diary: { error: 'RAW_DIARY_SECRET_ERR_DO_NOT_SHOW', status: 502 },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: false, baseUrl: EXT_URL }] },
      expectedNote: GENERIC_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'R2-1D: old server omitting service and diary -> read-only, generic sentence',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL } },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, baseUrl: EXT_URL }] },
      expectedNote: GENERIC_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'External address different from Diary address -> still ALWAYS read-only, generic sentence',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: EXT_URL } },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: OTHER_URL } },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: false, baseUrl: EXT_URL, options: [{ model: 'Synthetic-Embed-V2', profile: 'gemma', served: true }] }] },
      expectedNote: GENERIC_SENTENCE,
      expectedBadge: /Answering/i,
    },
    {
      name: 'Both baseUrls null (server did not give an address) -> generic sentence, never claims Diary shares it',
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: null } },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: null } },
        service: { managed: true, enabled: true, stale: false },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: true, baseUrl: null }] },
      expectedNote: GENERIC_SENTENCE,
      expectedBadge: /Answering/i,
    },
  ];

  const posts = [];
  let current = scenarios[0];
  let failRefresh = false;

  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/embedding' && method === 'POST') {
      posts.push(body);
      return json(409, { error: 'should never post' });
    }
    if (p === '/api/embedding' && method === 'GET') {
      if (failRefresh) return json(503, { error: 'RAW_REFRESH_503_DO_NOT_SHOW' });
      return current.embed;
    }
    if (p === '/api/models/assignments' && method === 'GET') {
      if (current.assignStatus) return json(current.assignStatus, { error: 'unavailable' });
      return current.assign;
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EmbeddingAdminSection } = await d.ssr('/src/v2/shell/EmbeddingAdminSection.tsx');
    for (let i = 0; i < scenarios.length; i++) {
      current = scenarios[i];
      failRefresh = false;
      await d.mount(d.React.createElement(EmbeddingAdminSection, { key: `s-${i}` }));
      await d.settle(100);

      assert.match(d.q('[data-embedding-active]').textContent, /Synthetic-Embed-V1/, current.name);
      assert.match(d.q('[data-embedding-state]').textContent, current.expectedBadge, current.name);
      assert.equal(d.q('[data-embedding-readonly-note]').textContent.trim(), current.expectedNote, current.name);
      // Zero write controls anywhere in the card
      assert.equal(d.q('[data-admin-embedding] select'), null, `${current.name}: no model select`);
      const buttons = d.qa('[data-admin-embedding] button');
      assert.equal(buttons.length, 1, `${current.name}: only Refresh button allowed`);
      assert.ok(buttons[0].hasAttribute('data-embedding-refresh'), `${current.name}: sole button is Refresh`);
      assert.ok(!d.w.document.body.textContent.includes('RAW_DIARY_SECRET_ERR_DO_NOT_SHOW'), `${current.name}: raw Diary error never echoed`);
    }

    // Answering -> Not answering via Refresh, then Refresh 503 keeps last model visible without echoing raw text
    current = {
      embed: {
        projects: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl: SHARED_URL } },
        diary: { active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: SHARED_URL } },
        service: { managed: true, enabled: true, stale: true },
      },
      assign: { admin: true, services: [{ id: 'embedding', model: 'Synthetic-Embed-V1', state: 'active', canChange: true, managed: true, baseUrl: SHARED_URL }] },
    };
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(100);
    assert.match(d.q('[data-embedding-state]').textContent, /Not answering/i, 'stale service shows Not answering');

    failRefresh = true;
    await d.click(d.q('[data-embedding-refresh]'));
    await d.settle(100);
    assert.match(d.q('[data-embedding-active]').textContent, /Synthetic-Embed-V1/, 'keeps last model on Refresh error');
    assert.ok(d.q('[data-embedding-feedback]'), 'shows plain error on Refresh failure');
    assert.ok(!d.w.document.body.textContent.includes('RAW_REFRESH_503_DO_NOT_SHOW'), 'never echoes raw server 503');
  });
  assert.deepEqual(posts, [], 'EmbeddingAdminSection must issue ZERO POSTs');
});

// ── Search reranker (clean choice:null initial state, save, off-list preserve, reset) ────────

test('11 Reranker: choice:null is NOT dirty on load; toggle, save, off-list preservation, reset', async () => {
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

    assert.equal(d.q('[data-reranker-save]').disabled, true, 'nothing changed on load -> Save must be disabled');
    assert.equal(d.q('[data-reranker-reset]'), null, 'reset hidden when source is deployment');

    await d.click(d.q('[data-reranker-switch]'));
    await d.settle(40);
    assert.equal(d.q('[data-reranker-save]').disabled, false, 'Save enabled after user toggles switch');
    await setSelect(d, d.q('[data-reranker-select]'), 'llamacpp:Synthetic-BGE');
    await d.click(d.q('[data-reranker-save]'));
    await d.settle(120);
    assert.deepEqual(calls[0], { method: 'PUT', body: { enabled: true, choice: 'llamacpp:Synthetic-BGE' } });
    assert.ok(d.q('[data-reranker-reset]'), 'reset appears once source is admin');

    await d.click(d.q('[data-reranker-reset]'));
    await d.settle(40);
    await d.click(dialogConfirmButton(d));
    await d.settle(120);
    assert.equal(calls[1].method, 'DELETE');
    assert.equal(d.q('[data-reranker-reset]'), null);
    assert.match(d.q('[data-reranker-source]').textContent, /server default/i);
  });
});

test('11 Reranker: turning off an off-list saved choice omits choice key so server preserves it', async () => {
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

// ── Decision service (machine locked, dishonest save, reset, credential guard) ───────────────

test('12 Decision service: machine address non-editable; saved only if server echoed it; credentials blocked; reset works', async () => {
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

    const secretUrl = 'http://alice:super-secret-pw@decision-alt.example:8040';
    await d.setValue(d.q('[data-decision-url]'), secretUrl);
    await d.click(d.q('[data-decision-test]'));
    await d.settle(60);
    assert.equal(calls.length, 0, 'URL with credentials must NEVER be sent to server');
    assert.ok(!d.q('[data-decision-feedback]').textContent.includes('super-secret-pw'), 'secret never echoed');

    await d.setValue(d.q('[data-decision-url]'), 'http://decision-alt.example:8040');
    await d.setValue(d.q('[data-decision-timeout]'), '850');
    await setSelect(d, d.q('[data-decision-model]'), 'Synthetic-Decision-Standard');
    await d.click(d.q('[data-decision-test]'));
    await d.settle(100);
    assert.match(d.q('[data-decision-feedback]').textContent, /ready.*\/health/i);

    await d.click(d.q('[data-decision-save]'));
    await d.settle(120);
    assert.match(d.q('[data-decision-feedback]').textContent, /saved/i);
    assert.ok(d.q('[data-decision-reset]'));

    serverOverrideUrl = 'http://decision-machine.example:8040';
    await d.setValue(d.q('[data-decision-url]'), 'http://decision-other.example:8040');
    await d.click(d.q('[data-decision-save]'));
    await d.settle(120);
    assert.equal(d.q('[data-decision-url]').value, 'http://decision-machine.example:8040');
    assert.doesNotMatch(d.q('[data-decision-feedback]').textContent, /settings saved/i, 'must NOT claim saved when server returned a different URL');
    assert.match(d.q('[data-decision-feedback]').textContent, /different setting/i);

    assert.equal(d.q('[data-decision-url]').disabled, true, 'machine-supplied address must not be editable');
    assert.ok(d.q('[data-decision-machine-note]'), 'shows one sentence explaining why address cannot be edited');
    assert.match(d.q('[data-decision-machine-note]').textContent, /inference machine/i);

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

// ── Round 2 Proof R2-4: Allowed routing modes & truthful fallback sentences ──────────────────

test('Round 2 proof R2-4 (15 Allowed routing modes): accurate Local copy, fallback with project qualification, and Local-disallowed never contradicts itself', async () => {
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

    // Case A: Disallowing 'cloud' while storedMode is 'cloud' -> server effective mode is 'local' (which IS allowed).
    // Local radio IS checked + fallback sentence qualifies projects with their own allowed setting.
    await d.click(d.q('[data-routing-allowed-mode="cloud"] input'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(140);
    assert.deepEqual(puts[0], { allowed: ['local', 'hybrid'] });
    const checkedAfterCloudOff = [...d.qa('[role="radiogroup"]')[0].querySelectorAll('[role="radio"]')]
      .filter((r) => r.getAttribute('aria-checked') === 'true')
      .map((r) => r.textContent.trim());
    assert.deepEqual(checkedAfterCloudOff, ['Local'], 'disallowing Cloud selects Local');
    const fbA = d.q('[data-routing-fallback]').textContent.trim();
    assert.match(fbA, /Cloud.*not allowed.*Auto uses Local/i, 'reports Cloud -> Local fallback');
    assert.match(fbA, /Projects with their own allowed setting keep it\./, 'qualifies projects with their own allowed setting');

    // Case B (R2-4): Disallowing 'local' when storedMode is 'local' and allowed = ['cloud'].
    // Server returns mode:'local', storedMode:'local', allowed:['cloud'].
    // 0 radios checked AND sentence says "No allowed choice is set. Auto uses Local until you pick one." (NEVER "Local is not allowed, so Auto uses Local"!)
    allowed = ['cloud'];
    storedMode = 'local';
    await d.mount(d.React.createElement(PrivacyPane, { key: 'local-disallowed' }));
    await d.settle(140);
    const radiosB = [...d.qa('[role="radiogroup"]')[0].querySelectorAll('[role="radio"]')];
    const checkedB = radiosB.filter((r) => r.getAttribute('aria-checked') === 'true');
    assert.equal(checkedB.length, 0, 'when Local is disallowed and server falls back to Local, no allowed radio is checked');
    const fbB = d.q('[data-routing-fallback]').textContent.trim();
    assert.match(fbB, /No allowed choice is set\. Auto uses Local until you pick one\./, 'explains why no radio is checked');
    assert.match(fbB, /Projects with their own allowed setting keep it\./, 'qualifies projects with their own allowed setting');
    assert.doesNotMatch(fbB, /Local.*not allowed.*uses Local/i, 'MUST NEVER say Local is not allowed so Auto uses Local');

    // Case C: Disallowing 'local' and 'hybrid' when storedMode is 'hybrid' and allowed = ['cloud'].
    // Server still falls back to 'local', which is not allowed -> same truthful sentence, 0 radios checked.
    allowed = ['cloud'];
    storedMode = 'hybrid';
    await d.mount(d.React.createElement(PrivacyPane, { key: 'hybrid-cloud-only' }));
    await d.settle(140);
    const fbC = d.q('[data-routing-fallback]').textContent.trim();
    assert.match(fbC, /No allowed choice is set\. Auto uses Local until you pick one\./, 'hybrid -> local fallback when only cloud allowed');

    // Confirmation prompts & cannot uncheck last mode
    allowed = ['local', 'hybrid'];
    storedMode = 'local';
    await d.mount(d.React.createElement(PrivacyPane, { key: 'confirm-checks' }));
    await d.settle(140);
    await d.click(d.q('[data-routing-allowed-mode="cloud"] input'));
    await d.settle(30);
    await d.click(d.q('[data-routing-allowed-save]'));
    await d.settle(40);
    assert.equal(puts.length, 1, 'must confirm before allowing cloud');
    assert.match(d.q('[role="alertdialog"]').textContent, /changes where words are sent/i);
    await d.click(dialogCancelButton(d));
    await d.settle(40);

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

    await d.click(d.q('[data-routing-allowed-mode="hybrid"] input'));
    await d.settle(30);
    assert.equal(d.q('[data-routing-allowed-save]').disabled, true);
    assert.match(d.w.document.body.textContent, /at least one routing mode/i);
  });
});

// ── Edge states & pure helpers ───────────────────────────────────────────────────────────────

test('Piece C edge states: address normalization, Diary-shared check, credential stripping, double-click guard, i18n zero em dashes', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const api = await d.ssr('/src/v2/data/admin-services-api.ts');
    assert.equal(api.hasUrlCredentials('http://user:pass@host.example:8040'), true);
    assert.equal(api.hasUrlCredentials('http://token@host.example:8040'), true);
    assert.equal(api.hasUrlCredentials('http://u:p@bad host'), true);
    assert.equal(api.hasUrlCredentials('http://127.0.0.1:8040'), false);
    assert.equal(api.stripUrlCredentials('http://user:secret@host.example:8040/path'), 'http://host.example:8040');

    assert.equal(api.normalizeEmbeddingAddress('http://Embed.Example:8080/v1/'), 'http://embed.example:8080');
    assert.equal(api.normalizeEmbeddingAddress('http://embed.example:8080'), 'http://embed.example:8080');
    assert.equal(api.normalizeEmbeddingAddress('   '), null);
    assert.equal(api.normalizeEmbeddingAddress(null), null);

    assert.equal(api.diarySharesEmbeddingAddress(
      { projects: { active: { profile: 'p', model: 'm', baseUrl: 'http://embed.example:8080/v1' }, damaged: false }, service: null, diaryActiveAddress: 'http://embed.example:8080' },
    ), true);
    assert.equal(api.diarySharesEmbeddingAddress(
      { projects: { active: { profile: 'p', model: 'm', baseUrl: null }, damaged: false }, service: { managed: true, enabled: true, stale: false }, diaryActiveAddress: null },
    ), false, 'null === null must NOT claim Diary shares the address');
    assert.equal(api.diarySharesEmbeddingAddress(
      { projects: { active: { profile: 'p', model: 'm', baseUrl: 'http://a.example:8080/v1' }, damaged: false }, service: null, diaryActiveAddress: 'http://b.example:8080' },
    ), false);

    assert.equal(api.decisionMatchesSubmitted(
      { url: 'http://decision-alt.example:8040/', timeoutMs: 900, model: '' },
      { url: 'http://decision-alt.example:8040', timeoutMs: 900, model: '', source: 'admin' },
    ), true);
    assert.equal(api.decisionMatchesSubmitted(
      { url: 'http://decision-alt.example:8040', timeoutMs: 900, model: '' },
      { url: 'http://decision-machine.example:8040', timeoutMs: 900, model: '', source: 'machine' },
    ), false);
  });

  // Double-click guard: two clicks while PUT is pending produce exactly 1 PUT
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

  // All 9 locales have all Piece C keys with zero em dashes and no removed embedding write keys
  const dir = path.join(ROOT, 'src/v2/i18n/settings');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const prefixes = ['settings.admin.', 'settings.embed.', 'settings.reranker.', 'settings.decision.', 'settings.routingAllowed.', 'settings.privacy.modeFallback', 'settings.privacy.modeNoneAllowed'];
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
  assert.ok(en.size >= 85, `expected >= 85 Piece C keys in en-GB, found ${en.size}`);
  assert.equal(en.has('settings.embed.switchBtn'), false, 'removed embedding write keys must stay gone');
  assert.equal(en.has('settings.embed.sharedWithDiaryNote'), true);
  assert.equal(en.has('settings.embed.readOnlyNote'), true);
  assert.equal(en.has('settings.privacy.modeNoneAllowed'), true);
  for (const loc of locales) {
    const map = extract(loc);
    for (const key of en.keys()) {
      assert.ok(map.has(key), `${loc} missing key ${key}`);
      assert.ok(!map.get(key).includes('—'), `${loc} key ${key} must not contain an em dash`);
    }
  }
});
