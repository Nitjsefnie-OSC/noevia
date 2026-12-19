'use strict';
// noevia-web#328: the Agents screen had English written straight into its JSX (the run's "New task" and "Close", the task composer's
// "Add a task…", the approvals drawer, the sample panels), so the nine languages never reached it.
// (a) A source guard parses Agents.tsx with the TypeScript compiler and fails on any English left in what a person sees or hears.
// (b) A DOM check renders the screen in German (jsdom through Vite's SSR pipeline, tests/client/v2-dom-harness.cjs) and reads the words.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const ts = require('typescript');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const FILE = path.join(ROOT, 'src', 'v2', 'surfaces', 'Agents.tsx');

/** Text that may stay as written, with why. Everything else a person can see or hear goes through t(). */
const ALLOW = {};

const TEXT_ATTRS = new Set(['placeholder', 'aria-label', 'title', 'alt', 'label', 'inspectorTitle', 'preview']);
const hasWords = (s) => /[A-Za-z]{2,}/.test(s);

/** String pieces an expression would put on screen as they are: the expression itself, either branch of a ?:, either side of || ?? +, template text. */
function shownStrings(expr, out = []) {
  if (!expr) return out;
  if (ts.isStringLiteral(expr) || ts.isNoSubstitutionTemplateLiteral(expr)) out.push({ text: expr.text, node: expr });
  else if (ts.isParenthesizedExpression(expr)) shownStrings(expr.expression, out);
  else if (ts.isConditionalExpression(expr)) { shownStrings(expr.whenTrue, out); shownStrings(expr.whenFalse, out); }
  else if (ts.isBinaryExpression(expr) && [ts.SyntaxKind.BarBarToken, ts.SyntaxKind.QuestionQuestionToken, ts.SyntaxKind.PlusToken, ts.SyntaxKind.AmpersandAmpersandToken].includes(expr.operatorToken.kind)) {
    if (expr.operatorToken.kind !== ts.SyntaxKind.AmpersandAmpersandToken) shownStrings(expr.left, out);
    shownStrings(expr.right, out);
  } else if (ts.isTemplateExpression(expr)) {
    out.push({ text: expr.head.text, node: expr.head });
    for (const span of expr.templateSpans) out.push({ text: span.literal.text, node: span.literal });
  }
  return out;
}

/** Every piece of English in `source` that is not a key lookup: JSX text, text attributes, rendered expression strings, note setters, label/hint/title fields. */
function scan(source, fileName = 'Agents.tsx') {
  const sf = ts.createSourceFile(fileName, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const hits = [];
  const hit = (node, kind, text) => { if (hasWords(text) && !(text.trim() in ALLOW)) hits.push(`${sf.getLineAndCharacterOfPosition(node.getStart()).line + 1} [${kind}] ${text.trim()}`); };
  const visit = (node) => {
    if (ts.isJsxText(node)) hit(node, 'text', node.text);
    else if (ts.isJsxAttribute(node) && TEXT_ATTRS.has(node.name.getText(sf))) {
      const init = node.initializer;
      if (init && ts.isStringLiteral(init)) hit(init, node.name.getText(sf), init.text);
      else if (init && ts.isJsxExpression(init)) for (const s of shownStrings(init.expression)) hit(s.node, node.name.getText(sf), s.text);
    } else if (ts.isJsxExpression(node) && node.parent && (ts.isJsxElement(node.parent) || ts.isJsxFragment(node.parent))) {
      for (const s of shownStrings(node.expression)) hit(s.node, 'child', s.text);
    } else if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && /^set\w*(Note|Error|Message|Status|Text)$/.test(node.expression.text)) {
      for (const a of node.arguments) for (const s of shownStrings(a)) hit(s.node, node.expression.text, s.text);
    } else if (ts.isPropertyAssignment(node) && ['label', 'hint', 'title', 'placeholder', 'detail'].includes(node.name.getText(sf))) {
      for (const s of shownStrings(node.initializer)) if (!/^[a-z]+(\.[A-Za-z0-9_]+)+$/.test(s.text)) hit(s.node, `${node.name.getText(sf)}:`, s.text);
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return hits;
}

// ── (a) Source guard ─────────────────────────────────────────────────────────────────────────

test('#328 (a) Agents.tsx holds no English in JSX text, text attributes, rendered strings or label fields; nothing is allow-listed', () => {
  const src = fs.readFileSync(FILE, 'utf8');
  assert.deepEqual(scan(src), [], 'route these through t() with a key in all nine locales');
  for (const text of Object.keys(ALLOW)) assert.ok(src.includes(text.replace(/\n/g, '\\n')), `"${text}" is allow-listed but no longer in Agents.tsx; drop it from ALLOW`);
});

test('#328 (a) the guard itself catches each kind of English and leaves key lookups alone', () => {
  const bad = scan(`const L = [{ id: 'a', label: 'Manually approve' }];
    function A({ open, v }) { setSnapshotNote('Captured it');
      return (<div title="Go back" aria-label={open ? 'Collapse' : 'Expand'}>New task<input placeholder="Add a task..." />{v === 'x' ? 'Ask first' : 'No approvals'}<Pane title={\`\${v} background tasks\`} /></div>); }`);
  assert.deepEqual(bad.map((h) => h.replace(/^\d+ /, '')), [
    '[label:] Manually approve', '[setSnapshotNote] Captured it', '[title] Go back', '[aria-label] Collapse', '[aria-label] Expand', '[text] New task',
    '[placeholder] Add a task...', '[child] Ask first', '[child] No approvals', '[title] background tasks',
  ]);
  const good = scan(`const L = [{ id: 'a', label: 'agents.appr.manual' }];
    function A({ open, v }) { return (<div className="px-2 text-sm" aria-label={t('agents.tree.collapse')} data-x="Something">{t('agents.run.newTask')} · {v === 'add' ? '+ ' : '− '}<Badge variant="outline">{t('agents.sample.badge')}</Badge></div>); }`);
  assert.deepEqual(good, []);
});

test('#328 (a) every agents.* key Agents.tsx asks for is in all nine catalogues, and German is not an English copy', () => {
  const src = fs.readFileSync(FILE, 'utf8');
  const used = new Set([...src.matchAll(/'(agents\.[A-Za-z0-9_.]+)'/g)].map((m) => m[1]).filter((k) => !k.endsWith('.')));
  const cat = (loc) => fs.readFileSync(path.join(ROOT, 'src', 'v2', 'i18n', 'agents', `${loc}.ts`), 'utf8');
  const has = (text, key) => text.includes(`"${key}":`) || (text.includes(`"${key}.one":`) && text.includes(`"${key}.other":`));
  for (const loc of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const text = cat(loc);
    const missing = [...used].filter((k) => !has(text, k));
    assert.deepEqual(missing, [], `${loc} lacks keys Agents.tsx uses`);
  }
  const value = (text, key) => { const m = new RegExp(`"${key.replace(/\./g, '\\.')}": ("(?:[^"\\\\]|\\\\.)*")`).exec(text); return m && JSON.parse(m[1]); };
  const en = cat('en-GB'); const de = cat('de-DE');
  for (const key of ['agents.draft.placeholder', 'agents.draft.ask', 'agents.draft.askHint', 'agents.draft.send', 'agents.draft.started']) {
    assert.ok(value(en, key), `en-GB ${key}`);
    assert.notEqual(value(de, key), value(en, key), `de-DE ${key} is translated`);
  }
});

// ── (b) DOM check in German ──────────────────────────────────────────────────────────────────

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

/** One catalogue value, read from the source file (the test compares against the catalogue, not a copy of the German). */
function word(area, loc, key) {
  const text = fs.readFileSync(path.join(ROOT, 'src', 'v2', 'i18n', area, `${loc}.ts`), 'utf8');
  const m = new RegExp(`"${key.replace(/\./g, '\\.')}": ("(?:[^"\\\\]|\\\\.)*")`).exec(text);
  assert.ok(m, `${area}/${loc} has ${key}`);
  return JSON.parse(m[1]);
}
const de = (key) => word(key.split('.')[0], 'de-DE', key);
const en = (key) => word(key.split('.')[0], 'en-GB', key);

const SUMMARY = { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
const handler = (rel, method) => {
  if (rel === '/api/features') return { flags: { agents: true, codeHarness: true } };
  if (rel === '/api/code/harnesses') return { harnesses: [] };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  if (rel.startsWith('/api/agents/summary')) return SUMMARY;
  if (rel.startsWith('/api/agents/runs') && method === 'POST') return new Response(JSON.stringify({ runId: 'run-1' }), { status: 202, headers: { 'content-type': 'application/json' } });
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel.startsWith('/api/agents/feed')) return { items: [] };
  if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 1, usedToday: 0, runTokenCap: 1, maxRunSecs: 1 };
  return undefined;
};

/** The Agents screen as an administrator with the backend on, at phone width. */
async function mountAgents(d, hash) {
  d.w.localStorage.setItem('noevia.v2.showUnfinished', 'true');
  d.w.matchMedia = (q) => ({ matches: /max-width: 767px/.test(q), media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} });
  d.w.location.hash = hash;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
  const shell = { isMobile: true, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {} };
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const E = d.React.createElement;
  await d.mount(E(ShellContext.Provider, { value: shell }, E(TooltipProvider, null, E(UnfinishedProvider, null, E(ActiveTasksProvider, null, E(AgentsSurface))))));
  await d.settle(100);
}

test('#328 (b) in German the task composer, its approval label and the started note read in German', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', language: 'de-DE', handler }, async (d) => {
    await mountAgents(d, '#/agents');
    await d.waitFor(() => d.q('textarea')?.getAttribute('placeholder') === de('agents.feed.composerPlaceholder'), { what: 'the German composer placeholder' });
    const composer = d.q('textarea');
    await d.click(d.q('[data-bare-plus]'));
    const chip = await d.waitFor(() => d.q('[data-draft-approval]'), { what: 'the approval label inside + menu' });
    assert.equal(chip.textContent.trim(), de('agents.draft.ask'), 'the approval label reads German');
    assert.ok(!d.text().includes(en('agents.draft.ask')), 'no English approval label');
    await d.click(d.q('[data-bare-plus]'));
    await d.setValue(composer, 'Notizen aufräumen');
    const send = d.q(`button[aria-label="${de('agents.draft.send')}"]`);
    assert.ok(send, 'the send button reads German');
    await d.click(send);
    await d.waitFor(() => d.text().includes(de('agents.feed.routedStarted')), { what: 'the started note' });
    assert.ok(d.text().includes(de('agents.draft.openTask')), 'the Open task link is German');
    assert.ok(!d.text().includes(en('agents.feed.routedStarted')), 'no English started note');
  });
});
