'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { evaluateRouter, makeV1Adapter, DEFAULT_CASES } = require('./autorouter-v2-eval.cjs');

test('route-v2.json has >= 300 synthetic labelled cases across 15 categories, 9 languages, and >= 20 busy-queue cases', () => {
  const data = JSON.parse(fs.readFileSync(DEFAULT_CASES, 'utf8'));
  assert.ok(Array.isArray(data.cases), 'cases must be an array');
  assert.ok(data.cases.length >= 300, `expected >= 300 cases, got ${data.cases.length}`);
  assert.equal(data.categories.length, 15, 'must cover all 15 categories');

  const counts = {};
  const langs = new Set();
  let busyQueueAvoidSwap = 0;
  for (const c of data.cases) {
    assert.ok(c.id && c.input && c.expected, `malformed case ${c.id}`);
    counts[c.expected.category] = (counts[c.expected.category] || 0) + 1;
    langs.add(c.lang);
    if (c.input.runtime_state.queue_depth.p0_user > 0 && c.expected.must_avoid_swap) {
      busyQueueAvoidSwap += 1;
    }
  }
  for (const cat of data.categories) {
    assert.ok((counts[cat] || 0) >= 20, `category ${cat} needs >= 20 cases, got ${counts[cat] || 0}`);
  }
  assert.ok(langs.size >= 9, `expected >= 9 languages, got ${langs.size}`);
  assert.ok(busyQueueAvoidSwap >= 20, `expected >= 20 busy-queue swap-avoidance cases, got ${busyQueueAvoidSwap}`);
});

test('route.json has >= 300 backward-compatible cases', () => {
  const routePath = path.join(__dirname, 'cases', 'route.json');
  const route = JSON.parse(fs.readFileSync(routePath, 'utf8'));
  const total = Object.values(route).reduce((acc, arr) => acc + (Array.isArray(arr) ? arr.length : 0), 0);
  assert.ok(total >= 300, `expected >= 300 cases in route.json, got ${total}`);
  const valid = new Set(['fast', 'smart', 'code', 'creative']);
  for (const [lang, arr] of Object.entries(route)) {
    for (const [label, msg] of arr) {
      assert.ok(valid.has(label), `invalid label ${label} in ${lang}`);
      assert.equal(typeof msg, 'string');
    }
  }
});

test('v1 baseline runs cleanly offline and reports all required metrics', async () => {
  const data = JSON.parse(fs.readFileSync(DEFAULT_CASES, 'utf8'));
  const report = await evaluateRouter(makeV1Adapter(), data);
  assert.equal(report.total_cases, data.cases.length);
  assert.equal(typeof report.metrics.role_accuracy_pct, 'number');
  assert.equal(typeof report.metrics.category_accuracy_pct, 'number');
  assert.equal(typeof report.metrics.diary_private_local_recall_pct, 'number');
  assert.equal(typeof report.metrics.unnecessary_swap_rate_pct, 'number');
  assert.ok(report.metrics.latency_ms.p95 < 5, `fallback p95 latency must be < 5 ms, got ${report.metrics.latency_ms.p95}`);
});

test('CLI emits counts/error codes only and never leaks turn text sentinel on stdout or stderr', () => {
  const sentinel = 'SYNTHETIC_TURN_SENTINEL_987654321';
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'ar2-eval-'));
  try {
    const badJson = path.join(tmp, 'bad.json');
    fs.writeFileSync(badJson, `{ "${sentinel}": broken_json`);

    let stdout = '';
    let stderr = '';
    let failed = false;
    try {
      execFileSync(process.execPath, [path.join(__dirname, 'autorouter-v2-eval.cjs'), '--cases', badJson], {
        encoding: 'utf8',
      });
    } catch (e) {
      failed = true;
      stdout = String(e.stdout || '');
      stderr = String(e.stderr || '');
    }
    assert.ok(failed, 'invalid JSON must exit non-zero');
    assert.ok(!stdout.includes(sentinel), 'stdout leaked sentinel on parse error');
    assert.ok(!stderr.includes(sentinel), 'stderr leaked sentinel on parse error');
    assert.match(stderr, /autorouter_eval_error:invalid_json/);

    const badCand = path.join(tmp, 'bad-cand.cjs');
    fs.writeFileSync(badCand, `module.exports = { name: 'bad', async route() { throw new Error('${sentinel}'); } };\n`);
    stdout = '';
    stderr = '';
    failed = false;
    try {
      execFileSync(process.execPath, [path.join(__dirname, 'autorouter-v2-eval.cjs'), '--candidate', badCand], {
        encoding: 'utf8',
      });
    } catch (e) {
      failed = true;
      stdout = String(e.stdout || '');
      stderr = String(e.stderr || '');
    }
    assert.ok(failed, 'throwing candidate must exit non-zero');
    assert.ok(!stdout.includes(sentinel), 'stdout leaked sentinel on candidate error');
    assert.ok(!stderr.includes(sentinel), 'stderr leaked sentinel on candidate error');
    assert.match(stderr, /autorouter_eval_error:eval_failed/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
