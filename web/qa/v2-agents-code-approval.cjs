#!/usr/bin/env node
// The question of a code task on the Agents page, in a real browser over the stub server, with made-up tasks: dark and light, 320 and 393 px with touch, 1280 px, German too.
// Checks: what is whole can be allowed once its end was in view, what is not can only be declined, a finished change is accepted in Code; nothing sticks out, 44 px for a finger.
//   npm run build && QA_SHOTS=<dir> node qa/v2-agents-code-approval.cjs
'use strict';
const { steady } = require('./steady.cjs');
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { takePort } = require('./ports.cjs');
const ROOT = path.join(__dirname, '..');
const DIST = path.resolve(process.env.QA_DIST || path.join(ROOT, 'dist'));
const PORT = takePort();
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = process.env.QA_SHOTS || '';
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
let failed = 0;
const check = (ok, m) => { if (!ok) failed++; console.log(`${ok ? 'PASS' : 'FAIL'}: ${m}`); };

const base = { id: 'ap', kind: 'edit', command: '', paths: [], reason: '', arguments: null, diff: null };
const TREE = '/workspaces/trees/b0143b06-2f05-4dd6-85a9-7124faf8a0de';
const CASES = {
  paths: { ...base, action: 'edit_file', title: `Edit ${TREE}/src/tally.py`, paths: [`${TREE}/src/tally.py`, `${TREE}/link/hosts`], workspace: TREE, placed: [{ path: `${TREE}/src/tally.py`, inside: true }, { path: `${TREE}/link/hosts`, inside: false }], changesTotal: 2, changes: [{ path: `${TREE}/src/tally.py`, oldText: 'a\n', newText: 'b\n', oldCut: false, newCut: false }, { path: `${TREE}/link/hosts`, oldText: 'c\n', newText: 'd\n', oldCut: false, newCut: false }] },
  edit: { ...base, action: 'edit_file', title: 'Edit src/units.ts', paths: ['src/units.ts'], reason: 'The short names are hard to read.', arguments: { replace_all: true }, diff: { path: 'src/units.ts', oldText: "export const G = 'g';\nexport const ML = 'ml';\n", newText: "export const G = 'gram';\nexport const ML = 'millilitre';\n" } },
  pi: { ...base, action: 'edit_file', title: 'edit', paths: ['src/units.ts'], changes: [], changesTotal: 0, arguments: { path: 'src/units.ts', edits: [{ oldText: "export const G = 'g';\n", newText: "export const G = 'gram';\n" }, { oldText: "export const ML = 'ml';\n", newText: "export const ML = 'millilitre';\n" }] } },
  empty: { ...base, action: 'edit_file', title: 'write', paths: ['notes/old.md'], changes: [], changesTotal: 0, arguments: { path: 'notes/old.md', content: '' } },
  twice: { ...base, action: 'edit_file', title: 'Edit src/units.ts', paths: ['src/units.ts'], diff: { path: 'src/units.ts', oldText: 'one\n', newText: 'two\n' }, changesTotal: 2, changes: [{ path: 'src/units.ts', oldText: 'one\n', newText: 'two\n', oldCut: false, newCut: false }, { path: 'src/units.ts', oldText: 'three\n', newText: 'four\n', oldCut: false, newCut: false }] },
  hidden: { ...base, action: 'edit_file', title: 'Edit src/units.ts', paths: ['src/units.ts'], diff: { path: 'src/units.ts', oldText: 'one\n', newText: 'two\n' }, changesTotal: 2, changes: [{ path: 'src/units.ts', oldText: 'one\n', newText: 'two\n', oldCut: false, newCut: false }] },
  long: { ...base, action: 'execute_command', title: 'Move the recipes', kind: 'execute', command: Array.from({ length: 160 }, (_, i) => `mv recipes/old-${i + 1}.md recipes/${['spring', 'summer', 'autumn', 'winter'][i % 4]}/`).join('\n') },
  missing: { ...base, action: 'edit_file', title: 'Edit two files', paths: ['src/a.ts', 'src/b.ts'], diff: { path: 'src/a.ts', oldText: 'one\n', newText: 'two\n' } },
  finished: { ...base, action: 'review_change', title: 'Accept', kind: 'review', arguments: { branch: 'task/translate', baseSha: 'a1', headSha: 'b2' } },
  plan: { ...base, action: 'approve_plan', title: 'Approve the plan', kind: 'plan', arguments: { goal: 'x' }, plan: { goal: 'Find recipes by what is in the kitchen', context: ['Recipes are text files'], constraints: ['Keep the old search working'], investigation: ['How ingredients are written'], steps: [{ n: 1, do: 'Add a search by ingredient', done_when: 'Typing "leek" finds the soup' }], capabilities: ['read_repository', 'edit_file'], approval_boundaries: ['Installing a new library'], verification: ['The search tests pass'], completion: 'The search box finds recipes by ingredient', non_goals: ['Shopping lists'] } },
};

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, 'v2-stub-server.cjs'), String(PORT)], { env: { ...process.env, QA_DIST: DIST, QA_CODE: '1', AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' }, stdio: 'ignore' });
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  try {
    for (let i = 0; i < 100; i++) { try { if ((await fetch(`${BASE}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
    const VIEWS = [[320, 640, true, 'dark', 'de-DE'], [320, 640, true, 'light', 'en-GB'], [393, 852, true, 'dark', 'en-GB'], [393, 852, true, 'light', 'de-DE'], [1280, 800, false, 'dark', 'en-GB'], [1280, 800, false, 'light', 'de-DE']];
    await Promise.all(VIEWS.map(async ([w, h, phone, theme, lang]) => {
      const at = `${w}-${theme}-${lang.slice(0, 2)}`;
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, locale: lang, colorScheme: theme, deviceScaleFactor: phone ? 2 : 1, reducedMotion: 'reduce', ...(phone ? { isMobile: true, hasTouch: true } : {}) });
      await ctx.request.post(`${BASE}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
      await ctx.addInitScript((t) => { try { localStorage.setItem('noevia.v2.theme', JSON.stringify(t)); } catch { /* about:blank */ } }, theme);
      const p = await ctx.newPage();
      p.on('pageerror', (e) => check(false, `${at}: page error ${e.message}`));
      let now = 'edit'; const sent = [];
      await p.route(/\/api\/code\/active$/, (route) => route.fulfill({ json: { total: 1, tasks: [{ id: 'qa-code', projectId: 'kitchen', projectName: 'Recipe box', title: 'Tidy the recipes', status: 'waiting_approval', stage: null, updatedAt: Date.now() - 120000, approvalAction: CASES[now].action }] } }));
      await p.route(/\/api\/projects\/kitchen\/code\/qa-code$/, (route) => route.fulfill({ json: { id: 'qa-code', status: 'waiting_approval', approval: { ...CASES[now], id: `ap-${now}` } } }));
      await p.route(/\/api\/projects\/kitchen\/code\/qa-code\/approve$/, (route) => { sent.push(route.request().postDataJSON()); return route.fulfill({ json: { ok: true } }); });
      const card = p.locator('[data-approval="open"]').last();
      const allows = card.locator('button').filter({ hasText: /^(Allow|Approve|Accept|Einmal|Für diese|Den Plan|Änderung annehmen|It’s all right|Ist in Ordnung)/ });
      const shot = async (name) => { if (SHOTS) { fs.mkdirSync(SHOTS, { recursive: true }); await p.screenshot({ path: path.join(SHOTS, `${name}-${at}.png`) }); } };
      const open = async (name) => {
        now = name;
        await p.goto('about:blank'); await p.goto(`${BASE}/ui-v2.html#/agents/tasks`);
        await card.waitFor({ state: 'visible', timeout: 15000 }); await p.waitForTimeout(300);
        const m = await card.evaluate((el, touch) => {
          const box = el.getBoundingClientRect();
          return { sideways: document.documentElement.scrollWidth - document.documentElement.clientWidth, out: [...el.querySelectorAll('*')].filter((x) => { const r = x.getBoundingClientRect(); return r.width > 0 && (r.left < box.left - 1 || r.right > box.right + 1); }).length,
            small: touch ? [...el.querySelectorAll('button')].filter((b) => b.getBoundingClientRect().height < 43.5).map((b) => b.textContent) : [] };
        }, phone);
        check(m.sideways <= 0 && m.out === 0 && m.small.length === 0, `${at} ${name}: nothing sticks out, and a finger has room (${JSON.stringify(m)})`);
      };
      /** Its beginning, then its end, each for long enough. */
      const end = async () => { for (const mark of ['[data-request-start]', '[data-action-end]']) { await card.locator(mark).evaluate((e) => e.scrollIntoView({ block: 'center' })); await p.waitForTimeout(500); } };

      await open('long');
      check((await card.locator('[data-line]').count()) === 160, `${at} long: all 160 lines are there`);
      await card.evaluate((e) => e.scrollIntoView({ block: 'start' })); await p.waitForTimeout(250); await shot('long');
      check((await card.locator('[data-question-more]').evaluate((e) => e.scrollWidth <= e.clientWidth + 1 && e.getBoundingClientRect().right <= e.closest('[data-approval]').getBoundingClientRect().right)), `${at} long: how far it goes on is said whole, on two lines if need be`);
      check((await allows.count()) === 2 && await allows.first().isDisabled(), `${at} long: from its start it cannot be allowed`);
      await end(); await shot('long-end');
      check(await allows.first().isEnabled() && await allows.last().isEnabled(), `${at} long: after its end was in view it can`);

      await open('edit'); await end(); await shot('edit');
      check((await card.locator('[data-line="del"]').count()) === 2 && /replace_all/.test(await card.innerText()), `${at} edit: the removed lines and the rest of the call are there`);
      await (await steady(allows.first())).click(); await p.waitForTimeout(200);
      check(JSON.stringify(sent) === JSON.stringify([{ decision: 'approve', approvalId: 'ap-edit' }]), `${at} edit: the answer names the question on screen (${JSON.stringify(sent)})`);

      await open('plan'); await end(); await shot('plan');
      check((await card.locator('[data-plan-field]').count()) === 10 && (await allows.count()) === 1 && await allows.first().isEnabled(), `${at} plan: ten fields, and it can be approved`);

      await open('pi'); await end(); await shot('pi');
      check((await card.locator('[data-action-change]').count()) === 2 && (await card.locator('[data-line="del"]').count()) === 2 && (await card.locator('[data-line="add"]').count()) === 2 && (await allows.count()) === 2 && !/oldText/.test(await card.innerText()), `${at} pi: an edit that stands only in the call is read as lines, both pieces`);
      await open('empty'); await end(); await shot('empty');
      check((await card.locator('[data-action-before]').count()) === 1 && (await card.locator('[data-line]').count()) === 0 && (await allows.count()) === 0 && /can’t be allowed here yet|noch nicht erlauben/.test(await card.innerText()), `${at} empty: a file written empty says so, and why it can only be declined`);
      await open('paths'); await end(); await shot('paths');
      const heads = await card.locator('.code-head > span:first-child').allInnerTexts();
      check(heads[0] === 'src/tally.py' && heads[1] === `${TREE}/link/hosts` && (await card.locator('[data-unplaced]').count()) === 1 && (await card.locator('[data-full-paths]').count()) === 1, `${at} paths: inside the folder by its place in it, one not confirmed whole and marked (${heads})`);
      await open('twice'); await end(); await shot('twice');
      check((await card.locator('[data-action-change]').count()) === 2 && (await allows.count()) === 2 && await allows.first().isEnabled(), `${at} twice: both changes to the one file are there`);
      await open('hidden'); await end(); await shot('hidden');
      check((await card.locator('[data-action-cut]').count()) === 1 && (await allows.count()) === 0, `${at} hidden: a second change that is not listed is said, and nothing allows`);

      await open('missing'); await end(); await shot('missing');
      check((await allows.count()) === 0 && (await card.locator('button').count()) === 2, `${at} missing: only Decline and the way to Code`);

      await open('finished'); await end(); await shot('finished');
      check((await allows.count()) === 0, `${at} finished: it is not accepted here`);
      await (await steady(card.locator('button').last())).click(); await p.waitForTimeout(200);
      check((await p.evaluate(() => location.hash)) === '#/code/kitchen/qa-code', `${at} finished: the way to Code`);
      await ctx.close();
    }));
  } catch (e) { check(false, `stopped: ${e.message}`); } finally { await browser.close(); server.kill(); }
  console.log(failed ? `RESULT: FAIL (${failed})` : 'RESULT: PASS');
  process.exit(failed ? 1 : 0);
})();
