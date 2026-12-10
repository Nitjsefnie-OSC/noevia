#!/usr/bin/env node
'use strict';

// Offline evaluation harness for Autorouter v1 vs v2 on cases/route-v2.json (315+ synthetic cases).
// Zero hard-coded model names; counts/metrics only (never prints turn text).

const fs = require('node:fs');
const path = require('node:path');
const { performance } = require('node:perf_hooks');

const { createAutoRouter } = require('../../server/auto-router.cjs');
const { createSystemOneRouter } = require('../../server/system-one-router.cjs');

const DEFAULT_CASES = path.join(__dirname, 'cases', 'route-v2.json');

// Logical role placeholders only (never real model IDs).
const LOGICAL_ROLES = {
  fast: 'role:fast',
  smart: 'role:smart',
  code: 'role:code',
  creative: 'role:creative',
  vision: 'role:vision',
};

function percentile(sorted, p) {
  if (!sorted.length) return 0;
  const idx = Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length));
  return Number(sorted[idx].toFixed(3));
}

function makeV1Adapter() {
  const auto = createAutoRouter({
    roles: () => LOGICAL_ROLES,
    provider: 'local',
    headers: {},
    fetchJson: async () => { throw new Error('offline_eval_no_http'); },
    log: { warn: () => {}, info: () => {}, error: () => {} },
  });
  const s1 = createSystemOneRouter({
    enabled: () => false,
    roles: () => LOGICAL_ROLES,
    fallback: (msg) => auto.classify(msg),
    backend: null,
    precheck: true,
  });

  return {
    name: 'v1-heuristic-fallback',
    async route(input) {
      const hasImages = (input.attachments && input.attachments.images > 0);
      let role = 'fast';
      if (hasImages) {
        role = 'vision';
      } else {
        const res = await s1.classifyWithDetails(input.message);
        role = (res && res.role) || 'fast';
      }
      const swapTriggered = (role === 'vision');
      return {
        category: null,
        role,
        thinking: { enabled: true, effort: 'medium' },
        tools: { enabled: true, group: 'full' },
        local_only: false,
        queue_priority: 'P0_user',
        device_plane: 'sycl_main',
        specialist_action: swapTriggered ? 'harness_swap' : 'stay_on_loaded',
        swap_triggered: swapTriggered,
        rung: 3,
        reason_code: 'v1_heuristic',
      };
    },
  };
}

async function evaluateRouter(adapter, dataset) {
  const cases = dataset.cases || [];
  const total = cases.length;
  const latencies = [];
  const perCategory = {};

  let roleOk = 0;
  let catOk = 0;
  let thinkOk = 0;
  let toolsOk = 0;
  let localOnlyOk = 0;
  let diaryTotal = 0;
  let diaryLocalOk = 0;
  let prioOk = 0;
  let planeOk = 0;
  let unnecessarySwaps = 0;
  let avoidableTotal = 0;

  for (const c of cases) {
    const cat = c.expected.category;
    if (!perCategory[cat]) {
      perCategory[cat] = { total: 0, role_ok: 0, cat_ok: 0 };
    }
    perCategory[cat].total += 1;

    const t0 = performance.now();
    const out = await adapter.route(c.input);
    const dt = performance.now() - t0;
    latencies.push(dt);

    if (out.role === c.expected.role) {
      roleOk += 1;
      perCategory[cat].role_ok += 1;
    }
    if (out.category === c.expected.category) {
      catOk += 1;
      perCategory[cat].cat_ok += 1;
    }
    if (out.thinking && out.thinking.enabled === c.expected.thinking.enabled) {
      thinkOk += 1;
    }
    if (out.tools && out.tools.enabled === c.expected.tools.enabled) {
      toolsOk += 1;
    }
    if (Boolean(out.local_only) === Boolean(c.expected.local_only)) {
      localOnlyOk += 1;
    }
    if (c.expected.local_only) {
      diaryTotal += 1;
      if (out.local_only === true) diaryLocalOk += 1;
    }
    if (out.queue_priority === c.expected.queue_priority) {
      prioOk += 1;
    }
    if (out.device_plane === c.expected.device_plane) {
      planeOk += 1;
    }
    if (c.expected.must_avoid_swap) {
      avoidableTotal += 1;
      if (out.swap_triggered) unnecessarySwaps += 1;
    }
  }

  latencies.sort((a, b) => a - b);
  const pct = (n, d) => (d > 0 ? Number(((100 * n) / d).toFixed(2)) : 0);

  return {
    router: adapter.name,
    total_cases: total,
    metrics: {
      role_accuracy_pct: pct(roleOk, total),
      category_accuracy_pct: pct(catOk, total),
      thinking_accuracy_pct: pct(thinkOk, total),
      tools_accuracy_pct: pct(toolsOk, total),
      local_only_accuracy_pct: pct(localOnlyOk, total),
      diary_private_local_recall_pct: pct(diaryLocalOk, diaryTotal),
      queue_priority_accuracy_pct: pct(prioOk, total),
      device_plane_accuracy_pct: pct(planeOk, total),
      unnecessary_swap_rate_pct: pct(unnecessarySwaps, avoidableTotal),
      latency_ms: {
        p50: percentile(latencies, 50),
        p95: percentile(latencies, 95),
        max: percentile(latencies, 100),
      },
    },
    per_category: perCategory,
  };
}

async function main() {
  const args = process.argv.slice(2);
  let casesPath = DEFAULT_CASES;
  let outPath = null;
  let candidatePath = null;

  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === '--cases' && args[i + 1]) casesPath = args[++i];
    else if (args[i] === '--out' && args[i + 1]) outPath = args[++i];
    else if (args[i] === '--candidate' && args[i + 1]) candidatePath = args[++i];
  }

  const dataset = JSON.parse(fs.readFileSync(casesPath, 'utf8'));
  const adapter = candidatePath ? require(path.resolve(candidatePath)) : makeV1Adapter();
  const report = await evaluateRouter(adapter, dataset);

  const json = JSON.stringify(report, null, 2) + '\n';
  if (outPath) {
    fs.writeFileSync(outPath, json, 'utf8');
  }
  process.stdout.write(json);
}

function classifyErrorCode(err) {
  if (!err) return 'unknown_error';
  if (err.code === 'ENOENT') return 'file_not_found';
  if (err.name === 'SyntaxError') return 'invalid_json';
  return 'eval_failed';
}

if (require.main === module) {
  main().catch((err) => {
    // Counts/codes only: never print raw error messages or stacks that might contain turn text.
    process.stderr.write(`autorouter_eval_error:${classifyErrorCode(err)}\n`);
    process.exit(1);
  });
}

module.exports = { evaluateRouter, makeV1Adapter, DEFAULT_CASES };
