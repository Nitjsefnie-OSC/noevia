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
const ALLOW = {
  'write_file\n  path: HomeLab/pages/weekly-2026-48.md\n  bytes: 1,284': 'a sample tool call shown as code (tool name, argument names, a path); code is not translated',
};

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

test('#328 (a) Agents.tsx holds no English in JSX text, text attributes, rendered strings or label fields; only the allow-listed sample address', () => {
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
  for (const key of ['agents.run.newTask', 'agents.tasks.addPlaceholder', 'agents.appr.title', 'agents.appr.desc', 'agents.composer.ask', 'agents.sample.banner', 'agents.access.note']) {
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

const HARNESS = { id: 'h-a', label: 'Harness A', available: true, reason: null, authModes: ['local'], signedIn: false, localEndpoint: true, version: '1.0.0' };
const handler = (rel) => {
  if (rel === '/api/features') return { flags: { codeHarness: true } };
  if (rel === '/api/code/harnesses') return { harnesses: [HARNESS] };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  return undefined;
};

/** The Agents screen as an administrator with "Show unfinished features" on, at phone width (the approvals list is a drawer there). */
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

// Every wait below is for a sign that does not depend on the language (a node appearing); the words are then asserted, so English fails as an assertion.
const ready = (d) => d.waitFor(() => d.qa('[role="tab"]').some((x) => x.textContent === de('agents.tab.tasks')), { what: 'the German catalogue (the Tasks tab, already translated on main)' });

test('#328 (b) in German the composer, the approvals drawer and the new-task run read in German', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents/feed', language: 'de-DE', handler }, async (d) => {
    await mountAgents(d, '#/agents/feed');
    await ready(d);
    const composer = await d.waitFor(() => d.q('textarea'), { what: 'the composer' });
    assert.equal(composer.getAttribute('placeholder'), de('agents.composer.ask'), 'the composer placeholder is German');

    // The approvals drawer (phone width): its title and description.
    const chip = d.byText('button', de('agents.appr.chipManual'));
    assert.ok(chip, 'the approval chip reads German');
    await d.click(chip);
    const drawer = await d.waitFor(() => d.q('[data-slot="drawer-content"]'), { what: 'the approvals drawer to open' });
    const heading = drawer.querySelector('h2');
    assert.ok(heading, 'the drawer has a title');
    assert.equal(heading.textContent, de('agents.appr.title'), 'the approvals drawer title is German');
    assert.ok(drawer.textContent.includes(de('agents.appr.desc')), 'the drawer description is German');
    assert.ok(drawer.textContent.includes(de('agents.appr.manual')) && drawer.textContent.includes(de('agents.appr.skipHint')), 'the choices are German');
    assert.ok(!drawer.textContent.includes(en('agents.appr.desc')), 'no English description');
    await d.click(d.byText('[data-slot="drawer-content"] button', de('agents.appr.manual')));
    await d.waitFor(() => d.qa('[data-slot="drawer-content"]').length === 0, { what: 'the drawer to close after a choice' });

    // A new task: describe it, pick the harness, start; the run reads "Neue Aufgabe" with a German Close.
    await d.setValue(composer, 'Notizen aufräumen');
    const send = d.q(`button[aria-label="${de('common.send')}"]`);
    assert.ok(send, 'the send button');
    await d.click(send);
    await d.waitFor(() => d.qa('[data-harness]').length > 0 && !d.qa('button').find((b) => b.textContent === de('agents.harness.start'))?.disabled, { what: 'the harness list and an enabled Start' });
    await d.click(d.qa('button').find((b) => b.textContent === de('agents.harness.start')));
    await d.waitFor(() => d.qa('ol.list-decimal li').length === 3, { what: 'the run plan to show' });
    assert.ok(d.text().includes(de('agents.run.newTask')), 'New task is German');
    assert.ok(!d.text().includes(en('agents.run.newTask')), 'no English New task');
    assert.equal(d.qa('button').filter((b) => b.textContent === de('common.close')).length, 1, 'Close is German');
    assert.equal(d.qa('button').filter((b) => b.textContent === 'Close').length, 0, 'no English Close');
    assert.equal(d.q('textarea').getAttribute('placeholder'), de('agents.composer.message'), 'the follow-up placeholder is German');
    assert.deepEqual(d.qa('ol.list-decimal li').map((li) => li.textContent), [de('agents.run.step1'), de('agents.run.step2'), de('agents.run.step3')], 'the sample plan is German');
  });
});

test('#328 (b) in German the sample task composer has a German placeholder, label and Add button', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents/tasks', language: 'de-DE', handler }, async (d) => {
    await mountAgents(d, '#/agents/tasks');
    await ready(d);
    const input = await d.waitFor(() => d.q('form input'), { what: 'the sample task composer' });
    assert.equal(input.getAttribute('placeholder'), de('agents.tasks.addPlaceholder'), 'the task composer placeholder is German');
    assert.equal(input.getAttribute('aria-label'), de('agents.tasks.addAria'));
    assert.ok(d.byText('form button', de('agents.add')), 'the Add button is German');
    assert.ok(d.text().includes(de('agents.tasks.sample')), 'the sample heading is German');
    assert.ok(!d.text().includes(en('agents.tasks.sample')), 'no English sample heading');
  });
});
