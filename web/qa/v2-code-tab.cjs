#!/usr/bin/env node
// Code as a tab of its own, in a real browser over the stub server, with made-up projects and tasks. Phone 320, 390 and 393 wide with touch, computer 1280 and 1440;
// black, dark and light; English and German. Checks: five tabs whose names are whole, the list, the box or the question in view and whole, only one surface while
// something waits, the code beside the talk on a computer, nothing sideways, 44 px for a finger, the paused notice, an older server without an error, no page error.
//   npm run build && QA_SHOTS=<dir> node qa/v2-code-tab.cjs
'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const BASE = `http://127.0.0.1:${PORT}`;
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const now = Date.now(); const min = 60000;
const OLD = 'export function Header() {\n  return <Bar title="Garden" />;\n}\n';
const NEW = 'export function Header() {\n  const [dark, setDark] = useTheme();\n  return (\n    <Bar title="Garden">\n      <Switch on={dark} set={setDark} />\n    </Bar>\n  );\n}\n';
const PATCH = 'diff --git a/src/calendar.ts b/src/calendar.ts\nindex 1a2b3c4..5d6e7f8 100644\n--- a/src/calendar.ts\n+++ b/src/calendar.ts\n@@ -8,7 +8,8 @@ export function weeks(from: Date) {\n   const out = [];\n   let day = from;\n   while (out.length < 52) {\n-    out.push(day.getMonth());\n+    // Months count from zero, a gardener does not.\n+    out.push(day.getMonth() + 1);\n     day = addDays(day, 7);\n   }\n   return out;\n@@ -31,3 +32,3 @@\n export const names = [\n-  "Sow",\n+  "Sow inside",\n   "Plant out",';
const base = { stage: null, error: null, branch: 'task/dark-mode', capabilities: ['read_repository', 'edit_file'], plan: null, meta: null, result: null, approval: null };
const TASKS = {
  garden: [
    { ...base, id: 'g1', status: 'waiting_approval', createdAt: now - 4 * min, updatedAt: now - 20000, task: 'Add a dark mode switch to the top bar and remember the choice.', steps: [{ id: '1', title: 'Read the project', status: 'done' }, { id: '2', title: 'Look for where the top bar is drawn', status: 'done' }],
      assistantOutput: { text: 'The top bar is in **one file**, so I add the switch there. The choice is kept in the browser.', truncated: false },
      approval: { id: 'ap-g1', action: 'edit_file', title: 'Edit src/Header.tsx', kind: 'edit', command: '', paths: ['src/Header.tsx'], reason: '', arguments: {}, diff: { path: 'src/Header.tsx', oldText: OLD, newText: NEW } } },
    { ...base, id: 'g2', status: 'completed', branch: 'task/seed-dates', createdAt: now - 130 * min, updatedAt: now - 120 * min, task: 'Fix the dates in the seed calendar, they are one month early.', steps: ['Read the project', 'Run the tests', 'Edit src/calendar.ts', 'Edit src/names.ts', 'Run the tests', 'Read the result', 'Commit the change'].map((title, i) => ({ id: String(i), title, status: 'done' })),
      assistantOutput: { text: 'The calendar counted months from zero. I corrected that and gave the first step a clearer name.\n\n- `src/calendar.ts`: months start at 1\n- the 14 tests pass', truncated: false },
      result: { tools: 9, allowed: 4, refused: 0, denied: 0 }, meta: { harness: 'pi', harnessVersion: null, protocolVersion: 1, usage: { input: 1, output: 2, total: 18400 }, context: { used: 1, size: 65536, percent: 28 }, commands: 2, failedCommands: 0, messageChunks: 1, limitations: ['Cost'] } },
    { ...base, id: 'g3', status: 'completed', createdAt: now - 3000 * min, updatedAt: now - 2900 * min, task: 'Make the photos smaller', steps: [], assistantOutput: null, result: { tools: 3 } },
  ],
  recipes: [
    { ...base, id: 'r1', status: 'running', createdAt: now - 9 * min, updatedAt: now - 5 * min, task: 'Search recipes by ingredient', steps: [{ id: '1', title: 'Read the project', status: 'done' }, { id: '2', title: 'Run the tests', status: 'running' }], assistantOutput: { text: 'I start with the tests, to see what the search does today.', truncated: false } },
    { ...base, id: 'r3', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Update the search library', steps: [{ id: '1', title: 'Read the project', status: 'done' }], assistantOutput: { text: 'The search library has a newer version. I run its tests before I change anything.', truncated: false },
      approval: { id: 'ap-r3', action: 'execute_command', title: 'Run the search tests', kind: 'execute', command: 'npm test --workspace search -- --grep "ingredient" --reporter spec', paths: [], reason: 'To see what works today', arguments: { command: 'npm test --workspace search -- --grep "ingredient" --reporter spec', cwd: 'packages/search' }, diff: null } },
    { ...base, id: 'r4', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Sort the old recipes', steps: [], assistantOutput: { text: 'I move them into folders by season.', truncated: false },
      approval: { id: 'ap-r4', action: 'execute_command', title: 'Move the recipes', kind: 'execute', command: Array.from({ length: 160 }, (_, i) => `mv recipes/old-${i + 1}.md recipes/${['spring', 'summer', 'autumn', 'winter'][i % 4]}/`).join('\n') + '\nls recipes', paths: [], reason: '', arguments: null, diff: null } },
    // Every change of the call (noevia#4626): three files whole; and one with parts missing.
    { ...base, id: 'r5', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Name the units in full', steps: [], assistantOutput: { text: 'Three places use the short names.', truncated: false },
      approval: { id: 'ap-r5', action: 'edit_file', title: 'Name the units in full', kind: 'edit', command: '', paths: ['src/units.ts', 'src/format.ts', 'docs/units.md'], reason: '', arguments: null, diff: null, changesTotal: 3, changes: [
        { path: 'src/units.ts', oldText: "export const G = 'g';\nexport const ML = 'ml';\n", newText: "export const G = 'gram';\nexport const ML = 'millilitre';\n", oldCut: false, newCut: false },
        { path: 'src/format.ts', oldText: 'return `${n}${unit}`;\n', newText: 'return `${n} ${unit}`;\n', oldCut: false, newCut: false },
        { path: 'docs/units.md', oldText: null, newText: '# Units\n\nAll units are written in full.\n', oldCut: false, newCut: false }] } },
    { ...base, id: 'r6', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Write the seed recipes anew', steps: [], assistantOutput: { text: 'I write the file anew.', truncated: false },
      approval: { id: 'ap-r6', action: 'edit_file', title: 'Write the seed recipes anew', kind: 'edit', command: '', paths: ['seed/recipes.json'], reason: '', arguments: null, diff: null, changesTotal: 3, changes: [
        { path: 'seed/recipes.json', oldText: null, newText: '[\n  { "name": "Lentil soup" },\n  { "name": "Flat', oldCut: false, newCut: true }] } },
    // An edit as pi sends it: no change described, both pieces only in the call.
    { ...base, id: 'r9', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Write the units out', steps: [], assistantOutput: { text: 'The short names stand in one file.', truncated: false },
      approval: { id: 'ap-r9', action: 'edit_file', title: 'edit', kind: 'edit', command: '', paths: ['src/units.ts'], reason: '', diff: null, changes: [], changesTotal: 0, arguments: { path: 'src/units.ts', edits: [
        { oldText: "export const G = 'g';\n", newText: "export const G = 'gram';\n" }, { oldText: "export const short = (n, unit) => `${n}${unit}`;\n", newText: "export const short = (n, unit) => {\n  return `${n} ${unit}`;\n};\n" }] } } },
    // A server that names the task's folder: the file by its place in it.
    { ...base, id: 'r10', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Add up the amounts', steps: [], assistantOutput: { text: 'I write the small program.', truncated: false },
      approval: { id: 'ap-r10', action: 'edit_file', title: 'write', kind: 'edit', command: '', paths: ['/workspaces/trees/b0143b06-2f05-4dd6-85a9-7124faf8a0de/tally.py'], reason: '', diff: null, workspace: '/workspaces/trees/b0143b06-2f05-4dd6-85a9-7124faf8a0de', placed: [{ path: '/workspaces/trees/b0143b06-2f05-4dd6-85a9-7124faf8a0de/tally.py', inside: true }], changes: [], changesTotal: 0, arguments: { path: '/workspaces/trees/b0143b06-2f05-4dd6-85a9-7124faf8a0de/tally.py', content: 'total = 0.0\nprint(total)\n' } } },
    { ...base, id: 'r7', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Plan the search', steps: [], assistantOutput: null,
      approval: { id: 'ap-r7', action: 'approve_plan', title: 'Approve the plan', kind: 'plan', command: '', paths: [], reason: 'Approving lets the coding agent start on it; every write it makes still asks.', arguments: { planHash: 'h', goal: 'x', steps: ['x'] }, diff: null,
        plan: { goal: 'Find recipes by what is in the kitchen', context: ['Recipes are stored as text files'], constraints: ['Keep the old search working'], investigation: ['How ingredients are written today'], steps: [{ n: 1, do: 'Read the ingredients of every recipe', done_when: 'A list per recipe exists' }, { n: 2, do: 'Add a search by ingredient', done_when: 'Typing "leek" finds the soup' }], capabilities: ['read_repository', 'edit_file'], approval_boundaries: ['Installing a new library'], verification: ['The search tests pass'], completion: 'The search box finds recipes by ingredient', non_goals: ['Shopping lists'] } } },
    { ...base, id: 'r8', status: 'waiting_approval', createdAt: now - 2 * min, updatedAt: now - 1 * min, task: 'Translate the recipes', steps: [], assistantOutput: { text: 'Both files are translated.', truncated: false },
      approval: { id: 'ap-r8', action: 'review_change', title: 'Accept', kind: 'review', command: '', paths: [], reason: '', arguments: { branch: 'task/translate', baseSha: 'a1', headSha: 'b2' }, diff: null } },
    { ...base, id: 'r2', status: 'failed', createdAt: now - 1700 * min, updatedAt: now - 1650 * min, task: 'Print one recipe on one page', steps: [], assistantOutput: null },
  ],
  // One the server ended before it began, with its sentence.
  bikes: [{ ...base, id: 'b2', status: 'failed', error: 'The engine was busy with something else. Try again in a moment.', createdAt: now - 3 * min, updatedAt: now - 3 * min, task: 'Show the longest ride first', steps: [{ id: 'harness.config', title: 'Pin the harness configuration', status: 'completed' }], assistantOutput: null },
    { ...base, id: 'b1', status: 'completed', createdAt: now - 4400 * min, updatedAt: now - 4300 * min, task: 'Export all rides as a table', steps: [], assistantOutput: null, result: { tools: 5 } }],
};
const NAMES = { garden: 'Garden site', recipes: 'Recipe box', bikes: 'Bike log' };
const ROWS = Object.entries(TASKS).flatMap(([projectId, list]) => list.filter((t) => !['r3', 'r4', 'r5', 'r6', 'r7', 'r8', 'r9', 'r10', 'b2'].includes(t.id)).map((t) => ({ id: t.id, projectId, projectName: NAMES[projectId], title: t.task, status: t.status, stage: null, updatedAt: t.updatedAt, approvalAction: t.approval?.action ?? null })));
const STATE = (id) => ({ repositories: [{ id: `${id}-app` }, { id: `${id}-notes` }], capabilities: ['read_repository', 'edit_file', 'execute_command', 'install_dependency', 'network', 'delete', 'git_push'], defaultCapabilities: ['read_repository', 'edit_file'], harnesses: [{ id: 'pi', label: 'pi', version: '1' }],
  promptPreparation: [{ id: 'direct', label: 'x', available: true, reason: 'x' }, { id: 'planner', label: 'y', available: true, reason: 'y' }], sandboxed: true, network: true, networkState: 'ready', tasks: TASKS[id] });

async function mock(p, { oldServer = false, paused = false } = {}) {
  const j = (route, json, status = 200) => route.fulfill({ json, status });
  await p.route(/\/api\/workspace$/, async (route) => { const r = await route.fetch(); const w = await r.json(); w.projects = Object.entries(NAMES).map(([id, name], i) => ({ ...w.projects[0], id, name, chats: [], files: [], memories: [], updatedAt: now - i * min })); await route.fulfill({ response: r, json: w }); });
  await p.route(/\/api\/code\/tasks$/, (route) => (oldServer ? j(route, { error: 'Not found.' }, 404) : j(route, { tasks: ROWS, total: ROWS.length })));
  await p.route(/\/api\/code\/active$/, (route) => { const t = ROWS.filter((r) => ['running', 'waiting_approval'].includes(r.status)); return j(route, { tasks: t, total: t.length }); });
  await p.route(/\/api\/projects\/(garden|recipes|bikes)\/code$/, (route) => (paused && /garden/.test(route.request().url()) ? j(route, { error: 'diary_tainted_external_refused' }, 403) : j(route, STATE(/projects\/(\w+)/.exec(route.request().url())[1]))));
  const long = (name) => ({ path: name, patch: `diff --git a/${name} b/${name}\n@@ -0,0 +1,201 @@\n${Array.from({ length: 201 }, (_, i) => `+${name} line ${i + 1}`).join('\n')}`, truncated: false });
  await p.route(/\/api\/projects\/\w+\/code\/\w+\/changes$/, (route) => (/\/b2\//.test(route.request().url()) ? j(route, { available: false, code: 'no_change' }) : /\/r8\//.test(route.request().url()) && !oldServer ? j(route, { available: true, baseSha: 'a1', headSha: 'b2', truncated: false, files: [long('soups.txt'), long('cakes.txt')] }) : oldServer ? j(route, { error: 'Not found.' }, 404) : j(route, { available: true, baseSha: 'a', headSha: 'b', truncated: false, files: [{ path: 'src/calendar.ts', patch: PATCH, truncated: false }] })));
  // A chat that started a task: the same question on the card there. The second one is an edit of two files of which an older server hands over one.
  await p.route(/\/api\/chats\/qa-c1\/history$/, (route) => (route.request().method() === 'GET' ? j(route, { revision: 'r1', history: [{ role: 'user', content: 'Update the search library' }, { role: 'assistant', content: 'Started a task.', coworkTask: { projectId: 'recipes', taskId: oldServer ? 'two' : 'r3', repository: 'recipes-app' } }] }) : j(route, { ok: true, revision: 'r2' })));
  await p.route(/\/api\/projects\/recipes\/code\/(r3|two)$/, (route) => { const r3 = TASKS.recipes.find((t) => t.id === 'r3'); return j(route, oldServer ? { ...r3, id: 'two', approval: { id: 'ap-two', action: 'edit_file', title: 'Edit two files', kind: 'edit', command: '', paths: ['src/a.ts', 'src/b.ts'], reason: '', arguments: null, diff: { path: 'src/a.ts', oldText: 'one\n', newText: 'two\n' } } } : r3); });
  await p.route(/\/novie-switch$/, (route) => j(route, { available: true, enabled: true, state: 'on', candidateTokens: [], jobsPaused: true }));
}

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const VIEWS = [
      { w: 393, h: 852, phone: true, theme: 'black' }, { w: 390, h: 844, phone: true, theme: 'light' }, { w: 320, h: 640, phone: true, theme: 'dark', lang: 'de-DE' },
      { w: 1440, h: 900, theme: 'black' }, { w: 1280, h: 800, theme: 'light' }, { w: 1280, h: 800, theme: 'dark', lang: 'de-DE' },
    ];
    // Each view is a browser context of its own, so they run side by side.
    await Promise.all(VIEWS.map(async ({ w, h, phone = false, theme, lang = 'en-GB' }) => {
      const at = `${w}-${theme}${lang === 'en-GB' ? '' : `-${lang.slice(0, 2)}`}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, locale: lang, colorScheme: theme === 'light' ? 'light' : 'dark', deviceScaleFactor: phone ? 2 : 1, reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      await mock(p);
      const shot = async (name) => { if (!SHOTS) return; fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${at}-${name}.png`) }); };
      const go = async (hash, wait) => {
        await p.goto('about:blank'); // a new address alone would keep the page
        await p.goto(`${BASE}/ui-v2.html${hash}`); await p.locator(wait).first().waitFor({ state: 'visible', timeout: 15000 });
        await p.evaluate((t) => { const d = document.documentElement.dataset; d.theme = t === 'light' ? 'light' : 'dark'; if (t === 'black') d.oled = 'on'; else delete d.oled; }, theme);
        await p.waitForTimeout(400);
      };
      const measure = async (what) => {
        const m = await p.evaluate((touch) => {
          const seen = (e) => { const r = e.getBoundingClientRect(); return r.width > 1 && r.height > 1 && getComputedStyle(e).visibility !== 'hidden' && !e.closest('[inert]'); };
          const small = !touch ? [] : [...document.querySelectorAll('main [data-code-page] :is(button, summary, select, .code-check), main .code-stop')].filter(seen).filter((e) => e.getBoundingClientRect().height < 43.5).map((e) => `${(e.getAttribute('aria-label') || e.textContent).trim().slice(0, 24)} ${Math.round(e.getBoundingClientRect().height)}`);
          const act = document.querySelector('[data-code-box], [data-question], [data-code-paused]')?.getBoundingClientRect(); const bar = document.querySelector('[data-phone-tabs]')?.getBoundingClientRect();
          const cut = [...document.querySelectorAll('[data-question] :is(p, button)')].filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.textContent);
          return { side: document.documentElement.scrollWidth - document.documentElement.clientWidth, inner: [...document.querySelectorAll('.code-scroll, .code-paper')].map((e) => e.scrollWidth - e.clientWidth), small, cut, act: act && { top: act.top, bottom: act.bottom }, floor: bar ? bar.top : window.innerHeight };
        }, phone);
        check(m.side <= 0 && m.inner.every((x) => x <= 0), `${at} ${what}: nothing sideways (${m.side}, ${m.inner})`);
        if (phone) check(m.small.length === 0, `${at} ${what}: 44 px for a finger (${m.small.join(', ') || 'all'})`);
        check(m.act && m.act.top > 0 && m.act.bottom <= m.floor + 1 && m.cut.length === 0, `${at} ${what}: the place he acts in is in view and whole (${m.cut})`);
      };

      /** What stands behind a word: inside the screen, a finger's height on a phone, no name cut off sideways. */
      const sheet = async (name) => {
        await p.locator('[data-choice-sheet]').waitFor(); await p.waitForTimeout(400); if (name) await shot(name);
        const m = await p.evaluate(() => { const e = document.querySelector('[data-choice-sheet]'); const r = e.getBoundingClientRect(); return { left: Math.round(r.left), right: Math.round(window.innerWidth - r.right), bottom: Math.round(window.innerHeight - r.bottom), wide: e.scrollWidth - e.clientWidth, solid: !e.closest('.nv-drawer') || (!/rgba|\/ 0?\./.test(getComputedStyle(e.closest('.nv-drawer')).backgroundColor) && Math.round(e.closest('.nv-drawer').getBoundingClientRect().bottom) >= window.innerHeight && !!document.elementFromPoint(window.innerWidth / 2, window.innerHeight - 6)?.closest('.nv-drawer')), low: [...e.querySelectorAll('button, input')].filter((b) => b.getBoundingClientRect().height < 43.5).length }; });
        check(m.left >= 0 && m.right >= 0 && m.bottom >= 0 && m.wide <= 0 && m.solid && (!phone || m.low === 0), `${at} ${name || 'sheet'}: whole and big enough (${JSON.stringify(m)})`);
      };

      await go('#/code/garden/g1', '[data-question]'); await shot('waits'); await measure('a question');
      const lines = await p.locator('[data-action-code] [data-line]').evaluateAll((all) => all.map((x) => x.dataset.line));
      check(lines.filter((x) => x === 'add').length === 6 && lines.filter((x) => x === 'del').length === 1, `${at}: the edit shows its lines (${lines.join(' ')})`);
      const surfaces = await p.evaluate(() => { const page = document.querySelector('[data-code-page]'); return [...page.querySelectorAll('*')].filter((e) => { const cs = getComputedStyle(e); const r = e.getBoundingClientRect(); return r.width > 60 && r.height > 30 && cs.backgroundColor !== 'rgba(0, 0, 0, 0)' && cs.backgroundColor !== getComputedStyle(document.body).backgroundColor && !e.closest('[data-question]'); }).map((e) => e.className || e.tagName); });
      check(surfaces.length === 1, `${at}: nothing but his message and the question is a surface (${surfaces.join(' | ')})`);
      check((await p.locator('.code-paper').count()) === (phone ? 0 : w >= 1280 ? 1 : 0), `${at}: the code stands ${phone ? 'under' : 'beside'} the talk`);
      const tabs = await p.locator(phone ? '[data-phone-tabs] button' : '[data-slim-menu] a').evaluateAll((all) => all.map((b) => { const el = b.querySelector(':scope > span:not(.tab-lit-icon, .sr-only)'); return { name: el.textContent, whole: el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().width <= b.getBoundingClientRect().width + 1 && b.getBoundingClientRect().right <= window.innerWidth + 1 }; }));
      check(tabs.length === (phone ? 5 : 6) && tabs.every((x) => x.whole), `${at}: the names of the menu are whole (${tabs.map((x) => `${x.name}${x.whole ? '' : '!'}`).join(', ')})`);
      check((await p.locator('.tbadge, .slim-badge').count()) === 0, `${at}: no badge`);
      if (phone) {
        await p.evaluate(() => { document.querySelector('.code-scroll').scrollTop = 0; }); await p.waitForTimeout(150); await shot('waits-top');
        await p.locator('[data-phone-tab="code"]').tap(); await p.locator('[data-phone-menu="code"] .code-row').first().waitFor({ state: 'visible' }); await p.waitForTimeout(500); await shot('menu');
      } else check((await p.locator('[data-rail-list="code"] .code-row').count()) === 6, `${at}: all six tasks are in the menu`);
      await go('#/code/recipes/r3', '[data-question]'); await shot('command'); await measure('a command');
      /** Its beginning in view, for long enough; the line then leads to the end. */
      const begin = async () => { await p.locator('[data-request-start]').evaluate((e) => e.scrollIntoView({ block: 'center' })); await p.waitForTimeout(450); };
      await go('#/code/recipes/r4', '[data-question-more]'); await shot('long'); await measure('a long command');
      const allow = p.locator('[data-answer="approve"]');
      const top = await p.locator('[data-action-code] [data-line]').first().boundingBox();
      check(top && top.y > 0 && top.y < h && await allow.isDisabled() && await p.locator('[data-answer="deny"]').isEnabled(), `${at}: a long command is met at its start, and only Decline works`);
      await p.locator('[data-question-more]').focus(); await p.keyboard.press('Enter'); await p.locator('[data-question-more]').waitFor({ state: 'detached', timeout: 5000 });
      check(await allow.isEnabled(), `${at}: after its end was in view, reached with the keyboard, it can be allowed`); await shot('long-end');
      const endAt = () => p.evaluate(() => { const y = document.querySelector('[data-action-end]').getBoundingClientRect().top; return y > 0 && y < window.innerHeight; });
      const there = await endAt(); await p.waitForTimeout(2600);
      check(there && await endAt(), `${at}: he is still at its end after the page has read again`);
      await go('#/code/recipes/r5', '[data-question]'); await shot('three-files'); await measure('three files');
      check((await p.locator('[data-action-change]').count()) === 3 && await p.locator('[data-answer="approve"]').count() === 1, `${at}: every file of the call stands above the question`);
      check((await p.locator('[data-action-before]').count()) === 1 && (await p.locator('[data-action-change] .code-count').count()) === 2, `${at}: the text without an old one is not called new, and has no count`);
      await go('#/code/recipes/r9', '[data-question]'); await shot('pi-edit'); await measure('an edit as pi sends it');
      check((await p.locator('[data-action-change]').count()) === 2 && (await p.locator('[data-action-code] [data-line="del"]').count()) === 2 && (await p.locator('[data-action-code] [data-line="add"]').count()) === 4 && await p.locator('[data-answer="approve"]').count() === 1, `${at}: an edit that stands only in the call is read as lines, both pieces, and can be allowed`);
      await go('#/code/recipes/r10', '[data-question]'); await shot('path'); await measure('a file by its place in the folder');
      check(!/workspaces/.test(await p.locator('[data-question]').innerText()) && (await p.locator('[data-action-code] .code-head span').first().innerText()) === 'tally.py', `${at}: the question and the code name the file, not the server's inner path`);
      await go('#/code/recipes/r6', '[data-question]'); await shot('missing'); await measure('parts missing');
      check((await p.locator('[data-action-cut]').count()) === 2 && await p.locator('[data-answer="approve"]').count() === 0, `${at}: what is missing is said twice, and there is no Allow`);
      const approve = p.locator('[data-answer="approve"]');
      await go('#/code/recipes/r7', '[data-question]'); await shot('plan'); await measure('a plan');
      check((await p.locator('[data-plan-field]').count()) === 10, `${at}: all ten fields of the plan are there`);
      if (await p.locator('[data-question-more]').count()) { check(await approve.isDisabled(), `${at}: a plan that goes on below cannot be approved yet`); await begin(); await p.locator('[data-question-more]').click(); await p.locator('[data-question-more]').waitFor({ state: 'detached', timeout: 5000 }); await shot('plan-end'); }
      check(await approve.isEnabled(), `${at}: with its end in view it can`);
      await go('#/code/recipes/r8', '[data-changes] [data-line]'); await shot('finished'); await measure('a long finished change');
      check((await p.locator('[data-changes] [data-line]').count()) === 402 && await approve.isDisabled(), `${at}: all 402 lines are open, and it cannot be accepted from the top`);
      await begin(); await p.locator('[data-question-more]').click(); await p.locator('[data-question-more]').waitFor({ state: 'detached', timeout: 5000 });
      check(await approve.isEnabled() && await endAt(), `${at}: at the end of its lines it can`); await shot('finished-end');
      await go('#/code/garden/g2', '[data-changes] .code-lines'); await shot('done'); await measure('a finished task');
      // The page may still be settling (a font, the box below): it is looked at when two measurements in a row are the same, five seconds at most.
      const stands = () => p.evaluate(() => { const at = (q) => { const r = document.querySelector(q)?.getBoundingClientRect(); return r ? [Math.round(r.top), Math.round(r.bottom)] : null; }; const e = document.querySelector('.code-scroll');
        return { lies: at('[data-work-lies]'), box: at('[data-code-box]'), scroll: [Math.round(e.scrollTop), e.scrollHeight, e.clientHeight], foot: at('.code-bottom'), free: getComputedStyle(e).paddingBottom }; });
      const first = await stands(); let rests = first; let still = false;
      for (let i = 0; i < 25 && !still; i++) { await p.waitForTimeout(200); const again = await stands(); still = JSON.stringify(again) === JSON.stringify(rests); rests = again; }
      check(still && rests.lies && rests.lies[0] > 0 && rests.lies[1] <= rests.box[0] + 1, `${at}: where the work of a finished task lies is said in view, over the box (${JSON.stringify(rests)}${JSON.stringify(first) === JSON.stringify(rests) ? '' : `, at first ${JSON.stringify(first)}`})`);
      const next = await p.evaluate(() => { const may = document.querySelector('[data-code-may]'); const lines = Math.round(may.querySelector('span').getBoundingClientRect().height / parseFloat(getComputedStyle(may).lineHeight)); const row = document.querySelector('[data-code-box] .comp-row').getBoundingClientRect(); const send = document.querySelector('[data-code-box] .send').getBoundingClientRect(); return { lines, right: Math.round(row.right - send.right), below: send.top >= may.getBoundingClientRect().bottom }; });
      check(next.lines <= (w < 360 ? 2 : 1) && next.right <= 12 && !next.below, `${at}: what the next task may do is on one line (two at 320), Send in its corner (${JSON.stringify(next)})`);
      await go('#/code/bikes/b2', '[data-again] button'); await shot('never-began'); await measure('a task that never began');
      check(/^The engine was busy with something else\. Try again in a moment\.$/.test((await p.locator('.code-column [role="alert"]').innerText()).trim()) && await p.locator('[data-again] button').isEnabled(), `${at}: the server's sentence stands there, and it can be tried again`);
      await go('#/code/recipes/r1', '.code-box-busy'); await shot('works'); await measure('a task that works');
      if (phone) { await go('#/code', '[data-code-page="list"] .code-row'); await shot('list'); check((await p.locator('[data-code-page="list"] .code-row').count()) === 6, `${at}: the list is the first page`);
        const clear = await p.evaluate(() => { const box = document.querySelector('.code-home'); box.scrollTop = box.scrollHeight; const row = [...box.querySelectorAll('.code-row')].at(-1).getBoundingClientRect(); const round = document.querySelector('.code-new').getBoundingClientRect(); return { row: Math.round(row.bottom), round: Math.round(round.top) }; });
        check(clear.row <= clear.round, `${at}: at the end of the list its last row stands clear of the round button (${JSON.stringify(clear)})`); }
      await go('#/code/new', '[data-code-page="new"] [data-code-box]'); await shot('new'); await measure('a new task');
      check((await p.locator('.code-column :is(h1, h2, p, button)').count()) === 3 && (await p.locator('.code-column [data-start-under]').count()) === 1 && (await p.locator('.code-column h1').count()) === 1, `${at}: one question, the folder and the project under it, nothing else`);
      const start = await p.evaluate(() => { const r = (q) => document.querySelector(q).getBoundingClientRect(); const [col, h1, where] = [r('.code-scroll'), r('.code-start h1'), r('.code-where')]; return { under: where.top >= h1.bottom - 1 && where.top - h1.bottom < 40, off: Math.round((h1.top + where.bottom) / 2 - (col.top + col.bottom) / 2), side: Math.round((h1.left + h1.right) / 2 - (col.left + col.right) / 2) }; });
      check(start.under && Math.abs(start.off) < h / 8 && Math.abs(start.side) < 12, `${at}: they stand in the middle (${JSON.stringify(start)})`);
      await p.locator('.code-where').click(); await sheet('folder');
      check((await p.locator('[data-folder]').allInnerTexts()).join() .includes('-app') && (await p.locator('[data-choice-sheet] button').count()) === 3 && (await p.locator('[data-listed-under]').count()) === 0, `${at}: the folders under their real names, and one quiet line`);
      await p.locator('[data-under]').click(); await sheet('listed-under'); check((await p.locator('[data-listed-under]').count()) === 3, `${at}: the projects are a choice of their own`);
      await p.locator('[data-listed-under][aria-pressed="true"]').click(); await p.locator('[data-folder]').first().waitFor();
      await p.locator('[data-folder]').first().click(); await p.locator('[data-choice-sheet]').waitFor({ state: 'hidden' }); await p.waitForTimeout(200);
      check(/-app$/.test((await p.locator('.code-where').innerText()).trim()), `${at}: one press chooses it`); await shot('new-chosen');
      if (!phone) {
        await p.locator('.code-where').click(); await p.locator('[data-folder]').first().click(); await p.locator('[data-code-may]').click(); await p.waitForTimeout(700);
        check(await p.locator('[data-choice-sheet] [data-may]').count() > 0, `${at}: a choice made and the next word pressed at once: the second stays open`);
        await p.keyboard.press('Escape'); await p.locator('[data-choice-sheet]').waitFor({ state: 'hidden' }); await p.waitForTimeout(300);
      }
      await p.locator('[data-code-may]').click(); await sheet('may');
      check(await p.locator('[data-may="execute_command"]').isEnabled() && await p.locator('.send').isDisabled(), `${at}: while a task waits the next one can be set up, not started`);
      await go('#/code/bikes', '[data-code-box]'); await p.locator('[data-code-may]').click(); await sheet('');
      const may = p.locator('[data-may="execute_command"]'); const was = await may.getAttribute('aria-checked'); await may.click();
      check((await may.getAttribute('aria-checked')) !== was, `${at}: with nothing at work a press changes what it may do`);
      await p.locator('[data-may="network"]').click(); await sheet('network');
      await p.locator('[data-choice-sheet] input').fill('registry.npmjs.org'); await sheet('network-named');
      await p.keyboard.press('Escape'); await p.locator('[data-choice-sheet]').waitFor({ state: 'hidden' }); await p.waitForTimeout(200); await shot('way-out'); await measure('the box says there is a way out');
      check(/registry\.npmjs\.org$/.test(await p.locator('[data-code-may]').innerText()) && await p.locator('[data-code-may]').evaluate((e) => e.scrollWidth <= e.clientWidth + 1), `${at}: the word names the site, whole`);
      const row = await p.evaluate(() => { const r = (q) => document.querySelector(q).getBoundingClientRect(); const [form, send, word] = [r('[data-code-box]'), r('[data-code-box] .send'), r('[data-code-may]')]; const line = parseFloat(getComputedStyle(document.querySelector('[data-code-may]')).lineHeight); return { right: Math.round(form.right - send.right), beside: send.left >= word.right - 1 && send.top < word.bottom && word.top < send.bottom, lines: Math.round((word.height - 1) / line) }; });
      check(row.right >= 0 && row.right <= 20 && row.beside, `${at}: Send stays at the right edge, beside the word (${JSON.stringify(row)})`);
      await go('#/projects/garden', '[data-project-code]'); await shot('project');
      check((await p.locator('main [role="tablist"]').count()) === 0, `${at}: a project page without a pill`);
      await p.locator('[data-project-code]').click(); const listAt = phone ? '[data-code-page="list"]' : '[data-rail-list="code"]'; await p.locator(`${listAt} .code-row`).first().waitFor(); await p.waitForTimeout(300); await shot('from-project');
      check((await p.locator(`${listAt} .code-row`).count()) === 3 && /Garden site/.test(await p.locator(`${listAt} [data-code-only]`).innerText()), `${at}: a project's line leads to the list, with only its tasks`);
      await go('#/code/99999999-9999-4999-8999-999999999999', '.code-note button'); await shot('nowhere');
      check(await p.locator('.code-note').evaluate((e) => { const r = e.getBoundingClientRect(); return r.top >= 0 && r.bottom <= window.innerHeight && e.innerText.trim().length > 20; }), `${at}: an address that leads nowhere says so in view`);
      await go('#/code/g2', '[data-changes] .code-lines'); check((await p.evaluate(() => location.hash)) === '#/code/garden/g2', `${at}: a task's address without its project finds it`);
      await go('#/chat/qa-c1', '[data-approval="open"]'); await begin(); await p.locator('[data-approval="open"] button').first().scrollIntoViewIfNeeded(); await p.waitForTimeout(500); await shot('chat');
      const card = await p.locator('[data-approval="open"]').evaluate((e) => { const b = e.getBoundingClientRect(); return { inside: [...e.querySelectorAll('*')].every((x) => { const c = x.getBoundingClientRect(); return !c.width || (c.left >= b.left - 1 && c.right <= b.right + 1); }), on: [...e.querySelectorAll('button')].filter((x) => !x.disabled).length }; });
      check(card.inside && card.on === 3, `${at}: in chat, a whole command in view has its three answers, and nothing sticks out (${JSON.stringify(card)})`);
      await p.unrouteAll({ behavior: 'ignoreErrors' }); await mock(p, { paused: true, oldServer: true });
      await go('#/code/garden', '[data-code-paused]'); await shot('paused'); await measure('locked');
      check((await p.locator('[role="alert"]').count()) === 0, `${at}: an older server is no error`);
      await go('#/chat/qa-c1', '[data-approval="open"]'); await p.locator('[data-approval="open"]').scrollIntoViewIfNeeded(); await shot('chat-declines');
      check(await p.locator('[data-approval="open"] button', { hasText: /Allow|Erlauben/ }).count() === 0 && await p.locator('[data-approval="open"] button').count() === 2, `${at}: in chat, a change that is not whole can only be declined or opened in Code`);
      await go('#/projects/recipes/code', '[data-code-box]');
      check((await p.locator('[data-code-paused]').count()) === 0, `${at}: Novie's Diary switch being on says nothing about his own tasks`);
      check((await p.evaluate(() => location.hash)) === '#/code/recipes', `${at}: the old address opens here`);
      await ctx.close();
    }));
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `${failed} failed` : 'all passed');
  process.exit(failed ? 1 : 0);
})();
