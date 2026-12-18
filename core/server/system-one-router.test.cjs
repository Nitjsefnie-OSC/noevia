'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { configuration, createSystemOneRouter } = require('./system-one-router.cjs');
const { createFeatures } = require('../tests/server/oracles/features-legacy.cjs');

function harness(decide = async () => ({ selected: 'smart', scores: { smart: 1 } })) {
  let on = false, calls = 0, legacy = 0;
  const router = createSystemOneRouter({ enabled: () => on, roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: async () => { legacy++; return 'fast'; }, env: { NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '50' }, log: () => {},
    backend: { supports: () => true, locality: 'local', decide: async (...args) => { calls++; return decide(...args); } } });
  return { router, enable: value => { on = value; }, counts: () => [calls, legacy] };
}
test('switch selects alternate logic and disabling restores legacy routing', async () => {
  const h = harness();
  assert.equal(await h.router.classify('hi'), 'fast');
  h.enable(true); assert.equal(await h.router.classify('hi'), 'smart');
  h.enable(false); assert.equal(await h.router.classify('hi'), 'fast');
  assert.deepEqual(h.counts(), [1, 2]);
});
test('malformed, failed and timed-out decisions use legacy routing', async () => {
  for (const decide of [async () => ({ selected: 'code', scores: { code: 1 } }),
    async () => { throw Error('model died'); }, () => new Promise(() => {})]) {
    const h = harness(decide); h.enable(true);
    assert.equal(await h.router.classify('hi'), 'fast'); assert.deepEqual(h.counts(), [1, 1]);
  }
});
test('role choices and input are bounded and no tenant state is retained', async () => {
  const seen = [];
  const h = harness(async request => { seen.push(request); return { selected: 'fast', scores: { fast: 1 } }; });
  h.enable(true);
  await h.router.classify('a'.repeat(2000)); await h.router.classify('tenant two');
  assert.equal(seen[0].context.stateText.length, 1000);
  assert.equal(seen[1].context.stateText, 'tenant two');
  assert.equal(seen[0].context.cloud, 'forbidden');
  assert.deepEqual(seen[0].options.map(o => o.id), ['fast', 'smart']);
});
test('Code is offered only with a configured Code role', async () => {
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast:'a', smart:'b', code:'c' }),
    fallback: () => { throw Error('unexpected fallback'); }, backend: { supports: () => true, locality:'local',
      decide: async request => { assert.equal(request.options[2].id, 'code'); return { selected:'code', scores:{code:1} }; } } });
  assert.equal(await router.classify('debug'), 'code');
});
test('private dedicated endpoint required; no credentials, public URL or redirect target config', () => {
  for (const value of [undefined, 'https://8.8.8.8', 'http://224.0.0.1/', 'http://10.0.0.1/?key=x', 'http://user:pass@127.0.0.1', 'http://127.0.0.1/path'])
    assert.ok(configuration({ COWORK_SYSTEM_ONE_URL: value }).reason);
  assert.equal(configuration({ COWORK_SYSTEM_ONE_URL:'http://127.0.0.1:9999/v1' }).baseUrl, 'http://127.0.0.1:9999');
});
test('experiment persists using existing feature settings but cannot enable without configuration', () => {
  const values = new Map(); const store = { get:k => values.get(k), set:(k,v) => values.set(k,v) };
  let features = createFeatures({ env:{}, store });
  assert.throws(() => features.set('systemOneRouting', true, 'admin'), e => e.status === 409);
  const env = { COWORK_SYSTEM_ONE_URL:'http://127.0.0.1:9999' };
  features = createFeatures({ env, store }); features.set('systemOneRouting', true, 'admin');
  assert.equal(createFeatures({ env, store }).enabled('systemOneRouting'), true);
  features = createFeatures({ env:{}, store });
  assert.equal(features.flags().systemOneRouting, false);
  features.set('systemOneRouting', false, 'admin');
  assert.equal(values.get('feature:systemOneRouting'), 'false');
});
test('role labels name concrete examples of each role (measured on Laya)', async () => {
  const seen = [];
  const h = harness(async request => { seen.push(request); return { selected: 'smart', scores: { fast: 0.2, smart: 0.8 } }; });
  h.enable(true); await h.router.classify('Compare two designs');
  assert.deepEqual(seen[0].options.map(o => o.id), ['fast', 'smart']);
  assert.match(seen[0].options[0].label, /one-line factual/);
  assert.match(seen[0].options[1].label, /comparing, planning, reasoning/);
});
test('each decision logs role, margin and fallback but never the message', async () => {
  const lines = [];
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: async () => 'fast', log: e => lines.push(e),
    backend: { supports: () => true, locality: 'local', decide: async () => ({ selected: 'smart', scores: { fast: 0.3, smart: 0.7 } }) } });
  await router.classify('secret synthetic text');
  assert.equal(lines[0].selected, 'smart'); assert.equal(lines[0].margin, 0.4); assert.equal(lines[0].fellBack, null);
  assert.ok(!JSON.stringify(lines).includes('secret'));
});

test('per-request detail preserves actual offered scores and isolates simultaneous decisions', async () => {
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: () => 'fast', log: () => {}, backend: { id: 'decision-service', supports: () => true,
      locality: 'local', decide: async request => {
        if (request.context.stateText === 'first') await new Promise(resolve => setTimeout(resolve, 5));
        return { selected: request.context.stateText === 'first' ? 'smart' : 'fast',
          scores: request.context.stateText === 'first' ? { fast: 0.23, smart: 0.77 } : { fast: 0.61, smart: 0.39 },
          metadata: { model: 'convaiinnovations/laya', calibrated: false } };
      } } });
  const [first, second] = await Promise.all([router.classifyWithDetails('first'), router.classifyWithDetails('second')]);
  assert.equal(first.role, 'smart'); assert.deepEqual(first.routingDecision.scores, { fast: 0.23, smart: 0.77 });
  assert.equal(second.role, 'fast'); assert.deepEqual(second.routingDecision.scores, { fast: 0.61, smart: 0.39 });
  assert.equal(first.routingDecision.model, 'convaiinnovations/laya');
  assert.equal(first.routingDecision.calibrated, false);
  assert.deepEqual(first.routingDecision.offered.map(o => o.id), ['fast', 'smart']);
  assert.ok(Number.isFinite(first.routingDecision.latencyMs));
  assert.ok(!JSON.stringify(first.routingDecision).includes('first'));
});

test('fallback detail has no fabricated classifier scores or private error text', async () => {
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: () => 'fast', log: () => {}, backend: { supports: () => true, locality: 'local',
      decide: async () => { throw Error('private synthetic backend error'); } } });
  const result = await router.classifyWithDetails('secret synthetic message');
  assert.equal(result.routingDecision.status, 'fallback');
  assert.equal(result.routingDecision.fallbackReason, 'no-backend-answered');
  assert.equal(result.routingDecision.fallbackCause, 'exception');
  assert.deepEqual(result.routingDecision.scores, {});
  assert.ok(!JSON.stringify(result).includes('private synthetic'));
  assert.ok(!JSON.stringify(result).includes('secret synthetic'));
});

test('#1070: a decision-service 503 reaches the route detail as its cause, not message text', async () => {
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: () => 'fast', log: () => {}, backend: { supports: () => true, locality: 'local',
      decide: async () => { throw Object.assign(Error('synthetic 503 body'), { reason: 'http-503' }); } } });
  const { routingDecision } = await router.classifyWithDetails('synthetic message');
  assert.equal(routingDecision.backend, 'legacy');
  assert.equal(routingDecision.fallbackReason, 'no-backend-answered');
  assert.equal(routingDecision.fallbackCause, 'http-503');
  assert.ok(!JSON.stringify(routingDecision).includes('synthetic 503'));
});

test('#1070: an accepted or unrouted decision has no fallback cause', async () => {
  const off = createSystemOneRouter({ enabled: () => false, roles: () => ({ fast: 'a', smart: 'b' }), fallback: () => 'fast', log: () => {} });
  assert.equal((await off.classifyWithDetails('x')).routingDecision.fallbackCause, null);
  const ok = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }), fallback: () => assert.fail('no fallback'),
    log: () => {}, backend: { supports: () => true, locality: 'local', decide: async () => ({ selected: 'fast', scores: { fast: 0.7, smart: 0.3 } }) } });
  assert.equal((await ok.classifyWithDetails('x')).routingDecision.fallbackCause, null);
});
test('#1901: clearly simple short asks go Fast with no decision call; reasoning asks still reach the decision service', async () => {
  const { clearlySimple } = require('./system-one-router.cjs');
  const h = harness(); h.enable(true);
  for (const m of ['count to twenty', 'Write a 4-line poem about autumn', 'Write a 300-word story about a cat',
    'Write a short story about a robot', 'Write a limerick about a dog', 'Tell me a short joke', 'List five fruits'])
    assert.equal(await h.router.classify(m), 'fast', m);
  assert.deepEqual(h.counts(), [0, 0]);
  for (const m of ['Explain how vaccines train the immune system', 'Write a 2000-word story about a cat',
    'Write a poem and explain why it rhymes', 'List the steps to debug this function', 'Plan a 3-day trip to Rome',
    'Write a short story\nabout a robot', 'hi', ''])
    assert.equal(clearlySimple(m), false, JSON.stringify(m));
  assert.equal(await h.router.classify('Compare TCP and UDP'), 'smart');
  assert.deepEqual(h.counts(), [1, 0]);
  const d = await h.router.classifyWithDetails('count to ten');
  assert.equal(d.routingDecision.status, 'accepted'); assert.equal(d.routingDecision.selectedRole, 'fast');
});
test('#1901: the compact wording gets route labels that name short simple tasks Fast; the standard one keeps its measured labels (the deprecated laya and kev still select them, #2093)', async () => {
  const { ROUTE_LABELS } = require('./system-one-router.cjs');
  for (const wording of ['compact', 'standard', 'kev', 'laya', undefined, 'unknown', 'Kev']) {
    let seen;
    const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }), fallback: async () => 'fast', log: () => {},
      backend: { wording, supports: () => true, locality: 'local', decide: async (r) => { seen = r.options; return { selected: 'fast', scores: { fast: 0.9, smart: 0.1 } }; } } });
    await router.classify('What is the capital of France?');
    const want = ROUTE_LABELS[{ kev: 'compact', compact: 'compact' }[wording] || 'standard'];
    assert.deepEqual(seen.map(o => o.label), [want.fast, want.smart]);
  }
  assert.equal(ROUTE_LABELS.standard.fast, 'Greetings, thanks, or a one-line factual answer');
  assert.match(ROUTE_LABELS.compact.fast, /short poem/);
  assert.deepEqual(Object.keys(ROUTE_LABELS), ['standard', 'compact']);
});

// Row 53: route.source and the sealed decision deadline.
const { routeSource, ROUTE_SOURCES } = require('./system-one-router.cjs');
function sourceOf(over, backendDecide, extra = {}) {
  const router = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }), fallback: async () => 'fast',
    env: { NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '50' }, log: () => {}, precheck: false, backend: { supports: () => true, locality: 'local', decide: backendDecide }, ...extra });
  return router.classifyWithDetails('Explain why the sky is blue in detail').then((classification) => ({ classification, source: routeSource({ wantsAuto: true, classification, effectiveRole: classification.role, ...over }) }));
}
test('route.source: the decision model answered', async () => {
  assert.equal((await sourceOf({}, async () => ({ selected: 'smart', scores: { smart: 1, fast: 0 } }))).source, 'decision_model');
});
test('route.source: not configured, no roles, or no backend', async () => {
  const off = createSystemOneRouter({ enabled: () => false, roles: () => ({ fast: 'a', smart: 'b' }), fallback: async () => 'fast', log: () => {} });
  const c = await off.classifyWithDetails('hi there');
  assert.equal(routeSource({ wantsAuto: true, classification: c, effectiveRole: c.role }), 'decision_model_unavailable');
  const none = createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a' }), fallback: async () => 'fast', log: () => {}, backend: { supports: () => true, locality: 'local', decide: async () => ({}) } });
  const c2 = await none.classifyWithDetails('hi there');
  assert.equal(routeSource({ wantsAuto: true, classification: c2, effectiveRole: c2.role }), 'decision_model_unavailable');
});
test('route.source: the decision model missed the deadline', async () => {
  const slow = await sourceOf({}, () => new Promise((r) => setTimeout(() => r({ selected: 'smart', scores: { smart: 1 } }), 500)));
  assert.equal(slow.classification.routingDecision.status, 'fallback');
  assert.equal(slow.source, 'decision_model_timeout');
});
test('route.source: manual, role pin, pre-check, legacy classifier and a later role move are never the decision model', () => {
  assert.equal(routeSource({ wantsAuto: false }), 'manual');
  assert.equal(routeSource({ wantsAuto: true, routeTarget: { row: { id: 'x' } }, classification: 'fast' }), 'role_pin');
  assert.equal(routeSource({ wantsAuto: true, classification: 'smart', effectiveRole: 'smart' }), 'default');
  const d = { status: 'accepted', backend: 'legacy' };
  assert.equal(routeSource({ wantsAuto: true, classification: { role: 'fast', routingDecision: d }, effectiveRole: 'fast' }), 'default');
  const ok = { status: 'accepted', backend: 'llama-logit' };
  assert.equal(routeSource({ wantsAuto: true, classification: { role: 'smart', routingDecision: ok }, effectiveRole: 'creative' }), 'default');
  assert.equal(routeSource({ wantsAuto: true, classification: { role: 'fast', routingDecision: { status: 'fallback', fallbackReason: 'low-confidence' } }, effectiveRole: 'fast' }), 'default');
  for (const s of ['decision_model', 'decision_model_unavailable', 'decision_model_timeout', 'manual', 'role_pin', 'default']) assert.ok(ROUTE_SOURCES.includes(s));
});
test('the decision deadline: 250 ms by default, the env moves it only inside 50..2000, anything else refuses startup', () => {
  const { decisionDeadlineFromEnv: f, DECISION_DEADLINE_DEFAULT_MS: d } = require('./system-one-router.cjs');
  assert.equal(d, 250);
  assert.equal(f({}), 250);
  assert.equal(f({ NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '50' }), 50);
  assert.equal(f({ NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '2000' }), 2000);
  for (const bad of ['', '49', '2001', '1.5', '-5', 'x', '0x80', ' 100', '1e3', '100ms']) {
    assert.throws(() => f({ NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: bad }), /refusing to start/, bad);
    assert.throws(() => createSystemOneRouter({ enabled: () => true, roles: () => ({}), fallback: async () => 'fast', env: { NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: bad } }), /refusing to start/);
  }
});
test('the router hands the decision call the sealed deadline, whatever the settings say', async () => {
  const seen = [];
  const mk = (env) => createSystemOneRouter({ enabled: () => true, roles: () => ({ fast: 'a', smart: 'b' }), fallback: async () => 'fast', env,
    getDeadlineMs: () => 1500, log: () => {}, precheck: false, backend: { supports: () => true, locality: 'local', decide: async (req) => { seen.push(req.constraints.deadlineMs); return { selected: 'fast', scores: { fast: 1 } }; } } });
  await mk({}).classify('Explain why the sky is blue in detail');
  await mk({ NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '700' }).classify('Explain why the sky is blue in detail');
  assert.deepEqual(seen, [250, 700]);
});

test('#3547: 1200 ms compose default accepts a slow CPU decision backend that misses the 250 ms code default', async () => {
  const slowBackend = {
    supports: () => true,
    locality: 'local',
    decide: async () => {
      await new Promise((r) => setTimeout(r, 90));
      return { selected: 'smart', scores: { fast: 0.1, smart: 0.9 } };
    },
  };
  const tight = createSystemOneRouter({
    enabled: () => true,
    roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: async () => 'fast',
    env: { NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '50' },
    log: () => {},
    precheck: false,
    backend: slowBackend,
  });
  const missed = await tight.classifyWithDetails('Explain why the sky is blue in detail');
  assert.equal(missed.routingDecision.status, 'fallback');
  assert.equal(missed.routingDecision.fallbackCause, 'deadline');

  const roomy = createSystemOneRouter({
    enabled: () => true,
    roles: () => ({ fast: 'a', smart: 'b' }),
    fallback: async () => 'fast',
    env: { NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS: '1200' },
    log: () => {},
    precheck: false,
    backend: slowBackend,
  });
  const answered = await roomy.classifyWithDetails('Explain why the sky is blue in detail');
  assert.equal(answered.role, 'smart');
  assert.equal(answered.routingDecision.status, 'accepted');
  assert.equal(answered.routingDecision.fallbackCause, null);
});
