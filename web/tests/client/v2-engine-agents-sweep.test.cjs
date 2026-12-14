'use strict';
// Sweep fixes for the v2 Engine and Agents surfaces. Pure rules are loaded directly; the poll hook is
// rendered in an isolated jsdom realm with a stubbed stats call (no network); the rest are source
// guards on the surface files, in the same style as ui-v2-shell.test.cjs.
const nodeTest = require('node:test');
const test = (name, fn) => nodeTest(name, { timeout: 30000 }, fn);
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');

const ROOT = path.join(__dirname, '..', '..');
const V2 = path.join(ROOT, 'src', 'v2');
const read = (...p) => fs.readFileSync(path.join(...p), 'utf8');
const engine = read(V2, 'surfaces', 'Engine.tsx');
const agents = read(V2, 'surfaces', 'Agents.tsx');

function loadPure(relPath) {
  const code = ts.transpileModule(read(ROOT, relPath), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports = {};
  vm.runInNewContext(code, { exports, require: () => ({}) });
  return exports;
}

// Every English key the surfaces read, checked against the v2 catalogues of the areas they import.
const EN_GB = Object.assign({}, ...['engine', 'agents', 'common'].map((area) => Object.values(loadPure(`src/v2/i18n/${area}/en-GB.ts`)).find((v) => v && typeof v === 'object')));

// --- 1. Engine strip: a failed stats poll is shown as an error, not "Reading engine status…" forever.
test('engine strip: a failed poll is reported, and the hook keeps the failure separate from loading', async (t) => {
  const { JSDOM } = require('jsdom');
  const { build } = require('esbuild');
  const stub = {
    name: 'stub-api',
    setup(b) {
      b.onResolve({ filter: /^\.\.\/\.\.\/shared\/api$/ }, () => ({ path: 'stub-api', namespace: 'stub' }));
      b.onLoad({ filter: /.*/, namespace: 'stub' }, () => ({ contents: 'export function fetchStats() { return globalThis.__fetchStats(); }', loader: 'js' }));
    },
  };
  const bundle = await build({
    stdin: {
      contents: `import { act } from 'react';
        import { createRoot } from 'react-dom/client';
        import { useEngineStatsState } from './src/v2/data/engine-status.ts';
        let state = null;
        let poll = 60000;
        function Probe() { state = useEngineStatsState(poll); return null; }
        const root = createRoot(document.getElementById('root'));
        // A new poll interval re-runs the hook's effect, so each mount with a new value is a fresh read.
        export async function mount(ms) { poll = ms ?? poll; await act(async () => { root.render(<Probe />); await new Promise((r) => setTimeout(r, 0)); }); }
        export async function unmount() { await act(async () => root.unmount()); }
        export function current() { return state; }`,
      resolveDir: ROOT, loader: 'tsx',
    },
    plugins: [stub], jsx: 'automatic', bundle: true, write: false, format: 'iife', globalName: 'EngineStatsFixture',
    platform: 'browser', define: { 'process.env.NODE_ENV': '"test"' }, logLevel: 'silent',
  });
  const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'http://localhost/', runScripts: 'outside-only', pretendToBeVisual: true });
  const w = dom.window;
  w.IS_REACT_ACT_ENVIRONMENT = true;
  w.MessageChannel = class { constructor() { this.port1 = { onmessage: null }; this.port2 = { postMessage: () => w.setTimeout(() => this.port1.onmessage?.(), 0) }; } };
  w.setInterval = () => 0; w.clearInterval = () => {};
  w.__fetchStats = () => Promise.reject(new Error('engine down'));
  w.eval(bundle.outputFiles[0].text);
  t.after(async () => { await w.EngineStatsFixture.unmount(); w.close(); });

  await w.EngineStatsFixture.mount();
  const failed = w.EngineStatsFixture.current();
  assert.equal(failed.failed, true, 'a rejected poll must be reported as failed');
  assert.equal(failed.stats, null);

  w.__fetchStats = () => Promise.resolve({ up: true, tokensPerSecond: 12, gpuPercent: 40, vramGb: 8, memoryGb: 20, requestCount: 0, timeToFirstToken: null });
  await w.EngineStatsFixture.mount(60001);
  const ok = w.EngineStatsFixture.current();
  assert.equal(ok.failed, false, 'a good reading clears the failure');
  assert.equal(ok.stats.up, true);
});

test('engine strip: the surface shows the failure as an alert and keeps the loading copy for the first read', () => {
  assert.match(engine, /const \{ stats, failed \} = useEngineStatsState\(15_000\);/);
  assert.match(engine, /if \(!stats\) return failed\s+\?\s*<p role="alert"[^>]*>\{t\('engine\.tel\.failed'\)\}<\/p>\s+:\s*<p[^>]*>\{t\('engine\.tel\.reading'\)\}<\/p>;/);
  assert.ok(EN_GB['engine.tel.failed'] && EN_GB['engine.tel.reading']);
  assert.doesNotMatch(engine, />Reading engine status…</);
});

// --- 2. Auto-tune is an administrator control: members are not offered the tab at all (the page's admin gate).
// Since the 2026-12-01 redesign Auto-tune is a secondary area (a quieter link, not a tab beside the model list), still administrators only.
test('auto-tune: only administrators get the Auto-tune link and its content', () => {
  assert.match(engine, /const isAdmin = session \? session\.user\.role === 'admin' : false;/);
  assert.match(engine, /MEMBER_ENGINE_TABS = \['models', 'live', 'connections', 'ai', 'usage'\]/, 'autotune is not a member area');
  assert.match(engine, /\['autotune', t\('engine\.tab\.autotune'\)\][\s\S]*?\.filter\(\(\[id\]\) => allowedTabs\.includes\(id\)\)/);
  assert.match(engine, /\{tab === 'autotune' && isAdmin && \(\s*<div[^>]*>\s*<AutoTunePicker /);
});

// --- 3. Model list states and the error are translated.
test('engine model list: loading, empty, headings, status and suggested labels come from keys', () => {
  for (const literal of ['Loading models…', 'No models installed yet.', 'Could not load the model list.', 'aria-label="Installed models"', "'Name', 'Size'", '>suggested</Badge>', "'failed' : m.loaded ? 'loaded' : 'ready'"]) {
    assert.ok(!engine.includes(literal), `English literal still in Engine.tsx: ${literal}`);
  }
  for (const key of ['engine.loadingModels', 'engine.noModels', 'engine.installed', 'engine.suggested']) {
    assert.match(engine, new RegExp(`t\\('${key.replace(/\./g, '\\.')}'\\)`), key);
    assert.ok(EN_GB[key], `en-GB has ${key}`);
  }
  for (const key of ['engine.col.name', 'engine.col.size', 'engine.col.context', 'engine.col.roles', 'engine.col.status', 'engine.st.loaded', 'engine.st.ready', 'engine.st.failed']) {
    assert.ok(EN_GB[key], `en-GB has ${key}`);
  }
});

// --- 4. The agents backend error is shown, not a "no agent runner" sample claim.
test('agents: a failed first read shows the real error instead of the no-agent-runner sample claim', () => {
  assert.match(agents, /const previewBanner = live \|\| !unfinished\s+\? undefined\s+: backend\.error \? <span role="alert" className="text-danger">\{backend\.error\}<\/span> : t\('agents\.sample\.banner'\);/);
  assert.match(EN_GB['agents.sample.banner'], /^Sample data: the server has no agent runner/);
  assert.match(agents, /\{backend\.error && \(live \|\| !unfinished\) && <p role="alert"/, 'the tab body alert shows whenever there is no preview banner to carry it');
});

// --- 5. The tool-list wait is capped.
test('tool list retry: the wait honours Retry-After (at least 1 s) and stops after the cap', () => {
  const { toolListRetryDelay, TOOL_LIST_MAX_RETRIES } = loadPure('src/v2/data/tool-list-retry.ts');
  assert.equal(TOOL_LIST_MAX_RETRIES, 5);
  assert.equal(toolListRetryDelay(0, 200), 1000);
  assert.equal(toolListRetryDelay(0, 3000), 3000);
  for (let retries = 0; retries < TOOL_LIST_MAX_RETRIES; retries += 1) assert.notEqual(toolListRetryDelay(retries, 2000), null);
  assert.equal(toolListRetryDelay(TOOL_LIST_MAX_RETRIES, 2000), null, 'no retry past the cap');
});

test('tool list retry: LiveTools uses the capped rule and shows the stalled message', () => {
  assert.match(agents, /const delay = toolListRetryDelay\(retries, e\.retryAfterMs\);\s+if \(delay === null\) \{ setStalled\(true\); return; \}/);
  assert.doesNotMatch(agents, /setTimeout\(load, Math\.max\(1000, e\.retryAfterMs\)\)/, 'the uncapped retry is gone');
  assert.match(agents, /\{stalled && <p role="alert"[^>]*>\{t\('agents\.tools\.stillPreparing'\)\}<\/p>\}/);
  assert.ok(EN_GB['agents.tools.stillPreparing']);
});

// --- 6. Token usage sentence is translated and locale-formatted.
test('agents token usage: one translated sentence, numbers formatted in the interface locale', () => {
  assert.match(agents, /\{t\('agents\.ctl\.tokens', \{ used: formatCount\(settings\.usedToday\), cap: formatCount\(settings\.dailyTokenCap\) \}\)\}/);
  assert.doesNotMatch(agents, /tokens today<\/span>/);
  assert.equal(EN_GB['agents.ctl.tokens'], '{used} of {cap} tokens today');
});

// --- 7. The run chooser's buttons and visible copy are translated (the chooser lives in AgentHarnesses.tsx since UI PR4).
test('agents run chooser: buttons and visible copy come from keys', () => {
  const chooser = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'surfaces', 'AgentHarnesses.tsx'), 'utf8');
  assert.ok(chooser.includes('export function HarnessChooser'), 'HarnessChooser found');
  for (const literal of ['Run this with…', '>Cancel<', 'Start ↵', 'Sign in in terminal', 'Writes always ask']) {
    assert.ok(!chooser.includes(literal), `English copy still in HarnessChooser: ${literal}`);
  }
  for (const key of ['agents.harness.runWith', 'agents.harness.start', 'agents.harness.missing', 'agents.harness.signInTerminal', 'agents.policy.writesAsk', 'agents.policy.commandsAsk', 'common.cancel']) {
    assert.ok(chooser.includes(`t('${key}')`), `chooser uses ${key}`);
    assert.ok(EN_GB[key], `en-GB has ${key}`);
  }
});
