#!/usr/bin/env node
// Walkthrough driver: a model plays a person using the app. It sees only what is on screen (a list of what can be clicked, the visible text and
// a screenshot) and acts only by clicking, typing and scrolling: no selectors, no test ids, no addresses past the home page. Every step is logged
// with its screenshot and the reason given, and the run is scored: clicks, dead ends, backtracks and how many layers deep the goal sat.
//
//   node cu.cjs start --run <dir> --goal <id> [--size 1440x900]      (starts a fresh synthetic server and browser for one goal)
//   node cu.cjs look|click N|at X Y|type N "text"|keys "text"|hover N|press Enter|scroll up|down [N]|back|upload N --run <dir> --why "..."
//   node cu.cjs done success|gave-up --run <dir> --why "..."
//
// Environment: QA_DIST (built web app, default ../../dist), QA_STUB (stub server, default ../v2-stub-server.cjs), PLAYWRIGHT_MODULE,
// QA_CHROME_PATH. Synthetic data and a synthetic account only.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const net = require('node:net');
const { spawn } = require('node:child_process');

const HERE = __dirname;
const GOALS = JSON.parse(fs.readFileSync(path.join(HERE, 'goals.json'), 'utf8'));
const argv = process.argv.slice(2);
const flag = (name, fallback) => { const i = argv.indexOf(`--${name}`); return i < 0 ? fallback : argv.splice(i, 2)[1]; };
const run = path.resolve(flag('run', '.'));
const why = flag('why', '');
const goalId = flag('goal');
const size = flag('size', '1440x900');
const [command, ...args] = argv;

const freePort = () => new Promise((resolve) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); }); });

// Commands pass through files in the run folder, so a caller needs no network access: request.json in, response.txt out.
async function client(verb = command, rest = args) {
  if (!fs.existsSync(path.join(run, 'ready'))) throw new Error('no run here: use "start" first');
  const response = path.join(run, 'response.txt');
  fs.rmSync(response, { force: true });
  fs.writeFileSync(path.join(run, 'request.tmp'), JSON.stringify({ command: verb, args: rest, why }));
  fs.renameSync(path.join(run, 'request.tmp'), path.join(run, 'request.json'));
  for (let i = 0; i < 900; i++) {
    if (fs.existsSync(response)) { process.stdout.write(fs.readFileSync(response, 'utf8')); return; }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('the driver did not answer (see driver.log in the run folder)');
}

// What a person can see and use right now: controls that are on screen and on top, then the readable text.
function look() {
  const W = innerWidth, H = innerHeight;
  const CONTROLS = 'button,a[href],input,textarea,select,summary,[role=button],[role=tab],[role=menuitem],[role=menuitemradio],[role=menuitemcheckbox],[role=option],[role=switch],[role=radio],[role=checkbox],[role=combobox],[role=link],[contenteditable=true]';
  const clean = (s) => (s || '').replace(/\s+/g, ' ').trim();
  const onTop = (e) => {
    const r = e.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.bottom <= 0 || r.top >= H || r.right <= 0 || r.left >= W) return null;
    const s = getComputedStyle(e);
    if (s.visibility === 'hidden' || Number(s.opacity) === 0 || e.closest('[inert]')) return null;
    for (const [fx, fy] of [[0.5, 0.5], [0.15, 0.5], [0.85, 0.5], [0.5, 0.2], [0.5, 0.8]]) {
      const x = r.left + r.width * fx, y = r.top + r.height * fy;
      if (x < 0 || y < 0 || x >= W || y >= H) continue;
      const hit = document.elementFromPoint(x, y);
      if (hit && (e === hit || e.contains(hit) || (e.labels && [...e.labels].some((l) => l.contains(hit))))) return { x, y };
    }
    return null;
  };
  const name = (e) => {
    const by = e.getAttribute('aria-labelledby');
    return clean(e.getAttribute('aria-label') || (by && by.split(' ').map((i) => document.getElementById(i)?.innerText).join(' ')) || (e.labels?.[0]?.innerText)
      || (e.matches('input,textarea,select') ? '' : e.innerText) || e.getAttribute('title') || e.getAttribute('placeholder') || e.querySelector('img')?.alt).slice(0, 90);
  };
  const controls = [];
  document.querySelectorAll('[data-cu]').forEach((e) => e.removeAttribute('data-cu'));
  for (const e of document.querySelectorAll(CONTROLS)) {
    if (e.disabled && e.tagName !== 'BUTTON') continue;
    const at = onTop(e);
    if (!at) continue;
    const role = e.getAttribute('role') || { A: 'link', BUTTON: 'button', SELECT: 'select', TEXTAREA: 'textbox', SUMMARY: 'disclosure' }[e.tagName] || (e.tagName === 'INPUT' ? ({ checkbox: 'checkbox', radio: 'radio', file: 'file' }[e.type] || 'textbox') : 'textbox');
    const state = [e.disabled || e.getAttribute('aria-disabled') === 'true' ? 'disabled' : '', e.getAttribute('aria-expanded') === 'true' ? 'open' : e.getAttribute('aria-expanded') === 'false' ? 'closed' : '',
      e.getAttribute('aria-checked') === 'true' || e.checked ? 'on' : '', e.getAttribute('aria-selected') === 'true' || e.getAttribute('aria-current') === 'page' ? 'selected' : '',
      e.matches('input,textarea') && e.value ? `value="${e.value.slice(0, 40)}"` : '', e.matches('textarea,input') && e.placeholder ? `placeholder="${e.placeholder.slice(0, 50)}"` : '', e.matches('select') ? `value="${e.selectedOptions[0]?.text}" options="${[...e.options].map((o) => o.text).join(' | ').slice(0, 200)}"` : ''].filter(Boolean).join(' ');
    e.setAttribute('data-cu', String(controls.length + 1));
    controls.push({ n: controls.length + 1, role, name: name(e), state, x: Math.round(at.x), y: Math.round(at.y) });
  }
  const text = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node && text.length < 60; node = walker.nextNode()) {
    const e = node.parentElement, t = clean(node.textContent);
    if (!t || !e || e.closest('button,a,[data-cu],script,style,.sr-only,[aria-hidden="true"]') || !onTop(e)) continue;
    const heading = e.closest('h1,h2,h3,[role=heading]');
    const line = (heading ? '## ' : '') + t.slice(0, 140);
    if (text.at(-1) !== line) text.push(line);
  }
  const more = [...document.querySelectorAll('*')].some((e) => e.clientHeight > 80 && e.scrollHeight > e.clientHeight + 8 && /(auto|scroll)/.test(getComputedStyle(e).overflowY) && onTop(e) && e.scrollTop + e.clientHeight < e.scrollHeight - 8);
  const layers = [...document.querySelectorAll('[role=dialog],[role=alertdialog],[role=menu],[role=listbox],[data-radix-popper-content-wrapper] > *')].filter((e, i, all) => e.getClientRects().length && !all.some((o) => o !== e && o.contains(e) && o.matches('[role=dialog],[role=menu],[role=listbox]')) && !e.matches('[role=tooltip]')).length;
  return { controls, text, more, layers, title: document.title };
}

async function serve() {
  const goal = GOALS.find((g) => g.id === goalId);
  if (!goal) throw new Error(`unknown goal ${goalId}; known: ${GOALS.map((g) => g.id).join(', ')}`);
  const [width, height] = size.split('x').map(Number);
  const touch = width < 1000;
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
  const stubPort = await freePort();
  const dist = path.resolve(process.env.QA_DIST || path.join(HERE, '..', '..', 'dist'));
  const stubFile = path.resolve(process.env.QA_STUB || path.join(HERE, '..', 'v2-stub-server.cjs'));
  const stub = spawn(process.execPath, [stubFile, String(stubPort)], { env: { ...process.env, QA_DIST: dist, ...goal.env }, stdio: ['ignore', fs.openSync(path.join(run, 'stub.log'), 'w'), 'inherit'] });
  const base = `http://127.0.0.1:${stubPort}`;
  for (let i = 0; i < 100; i++) { try { if ((await fetch(`${base}/api/ready`)).status < 500) break; } catch { /* not yet */ } await new Promise((r) => setTimeout(r, 100)); }
  const browser = await chromium.launch(process.env.QA_CHROME_PATH ? { executablePath: process.env.QA_CHROME_PATH } : {});
  const context = await browser.newContext({ viewport: { width, height }, reducedMotion: 'reduce', locale: 'en-GB', ...(touch ? { isMobile: true, hasTouch: true, deviceScaleFactor: 2, userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1' } : {}) });
  await context.request.post(`${base}/api/auth/login/password`, { data: { username: 'qa-v2', password: 'qa-v2-password' } });
  const page = await context.newPage();
  const sent = [];
  page.on('request', (r) => { if (r.method() !== 'GET' && r.url().includes('/api/') && !r.url().includes('/auth/')) sent.push(`${r.method()} ${r.url().slice(base.length)} ${(r.postData() || '').slice(0, 300)}`); });
  await page.goto(`${base}/ui-v2.html`);
  await page.waitForTimeout(1200);

  const steps = [];
  const seen = new Map();
  let state, finished = false;
  const signature = (s) => JSON.stringify([s.controls.map((c) => `${c.role}:${c.name}:${c.state}`), s.text, s.layers]);

  async function observe(entry) {
    await page.waitForTimeout(700);
    state = await page.evaluate(look);
    const sig = signature(state);
    const shot = `step-${String(steps.length + (entry ? 1 : 0)).padStart(2, '0')}.png`;
    await page.screenshot({ path: path.join(run, shot) });
    if (entry) {
      entry.changed = sig !== entry.before; delete entry.before;
      entry.returned = entry.changed && seen.has(sig) && entry.action === 'click';
      entry.layers = state.layers; entry.screenshot = shot; entry.requests = sent.splice(0);
      steps.push(entry);
      fs.appendFileSync(path.join(run, 'steps.jsonl'), `${JSON.stringify(entry)}\n`);
    }
    if (!seen.has(sig)) seen.set(sig, steps.length);
    return shot;
  }
  const render = (shot, note) => [
    note ? `NOTE: ${note}` : '', `SCREENSHOT: ${path.join(run, shot)}`, `LAYERS OPEN: ${state.layers}   PAGE: ${state.title}`,
    'ON SCREEN (click or type by number):', ...state.controls.map((c) => `  [${c.n}] ${c.role} "${c.name}"${c.state ? ` (${c.state})` : ''}`),
    'TEXT:', ...state.text.map((t) => `  ${t}`), state.more ? '(there is more below: scroll down)' : '', '',
  ].filter((l) => l !== '').join('\n') + '\n';

  async function act({ command: verb, args: rest, why: reason }) {
    if (finished) return 'this run is finished\n';
    if (verb === 'look') { const shot = await observe(); return render(shot); }
    if (!reason) return 'every action needs --why "..." (what you are trying to do)\n';
    const before = signature(state);
    const control = state.controls.find((c) => c.n === Number(rest[0]));
    const entry = { n: steps.length + 1, action: verb, target: control ? `${control.role} "${control.name}"` : rest.join(' '), why: reason, before };
    const target = control && page.locator(`[data-cu="${control.n}"]`);
    let note = '';
    try {
      if (verb === 'done') {
        finished = true;
        const result = score(rest[0], reason);
        fs.writeFileSync(path.join(run, 'result.json'), JSON.stringify(result, null, 1));
        setTimeout(async () => { await browser.close(); stub.kill(); process.exit(0); }, 200);
        return `${JSON.stringify(result, null, 1)}\n`;
      }
      if (['click', 'type', 'upload'].includes(verb) && !control) return `no control [${rest[0]}] on screen; run "look"\n`;
      if (verb === 'click') await page.mouse.click(control.x, control.y);
      else if (verb === 'type') { await target.click(); if (await target.evaluate((e) => e.matches('input,textarea,[contenteditable=true]'))) await page.keyboard.press('ControlOrMeta+a'); await page.keyboard.type(rest.slice(1).join(' ')); }
      else if (verb === 'press') await page.keyboard.press(rest[0]);
      else if (verb === 'at') { entry.target = `point ${rest[0]},${rest[1]}`; await page.mouse.click(Number(rest[0]), Number(rest[1])); } // anywhere visible in the screenshot, e.g. inside a terminal
      else if (verb === 'keys') { entry.target = 'whatever has the cursor'; await page.keyboard.type(rest.join(' ')); }
      else if (verb === 'hover') { if (!control) return `no control [${rest[0]}] on screen; run "look"\n`; await page.mouse.move(control.x, control.y); }
      else if (verb === 'back') await page.goBack();
      else if (verb === 'scroll') {
        const at = state.controls.find((c) => c.n === Number(rest[1])) || { x: width / 2, y: height / 2 };
        await page.mouse.move(at.x, at.y); await page.mouse.wheel(0, rest[0] === 'up' ? -height * 0.6 : height * 0.6);
      } else if (verb === 'upload') {
        const [chooser] = await Promise.all([page.waitForEvent('filechooser', { timeout: 4000 }), page.mouse.click(control.x, control.y)]);
        await chooser.setFiles(path.join(HERE, 'files', goal.file));
      } else return 'commands: look, click N, at X Y, type N "text", keys "text", hover N, press KEY, scroll up|down [N], back, upload N, done success|gave-up\n';
    } catch (err) { note = err.message.split('\n')[0]; entry.error = note; }
    const shot = await observe(entry);
    if (!entry.changed && verb === 'click') note = note || 'nothing visibly changed';
    if (steps.length >= 30) note = `${note} You have used ${steps.length} actions; a real person would give up soon.`.trim();
    return render(shot, note);
  }

  function score(outcome, explanation) {
    const clicks = steps.filter((s) => s.action === 'click' || s.action === 'upload' || s.action === 'at').length;
    return {
      goal: goal.id, size, outcome, explanation, actions: steps.length, clicks,
      deadEnds: steps.filter((s) => s.action === 'click' && !s.changed).length,
      backtracks: steps.filter((s) => s.action === 'back' || (s.action === 'press' && s.target === 'Escape') || s.returned).length,
      scrolls: steps.filter((s) => s.action === 'scroll').length,
      deepestLayers: Math.max(0, ...steps.map((s) => s.layers)),
      path: steps.map((s) => `${s.action} ${s.target}`),
    };
  }

  await observe();
  fs.writeFileSync(path.join(run, 'ready'), String(process.pid));
  let busy = false;
  setInterval(async () => {
    const request = path.join(run, 'request.json');
    if (busy || !fs.existsSync(request)) return;
    busy = true;
    let reply;
    try { const body = JSON.parse(fs.readFileSync(request, 'utf8')); fs.rmSync(request); reply = await act(body); } catch (err) { reply = `error: ${err.message}\n`; }
    fs.writeFileSync(path.join(run, 'response.tmp'), reply);
    fs.renameSync(path.join(run, 'response.tmp'), path.join(run, 'response.txt'));
    busy = false;
  }, 100);
  setTimeout(() => { browser.close().finally(() => { stub.kill(); process.exit(1); }); }, 90 * 60 * 1000).unref();
}

(async () => {
  if (command === 'serve') return serve();
  if (command === 'goals') { for (const g of GOALS) console.log(`${g.id}: ${g.goal}`); return undefined; }
  if (command === 'start') {
    fs.mkdirSync(run, { recursive: true });
    for (const f of ['ready', 'request.json', 'response.txt', 'steps.jsonl', 'result.json']) fs.rmSync(path.join(run, f), { force: true });
    const child = spawn(process.execPath, [__filename, 'serve', '--run', run, '--goal', goalId, '--size', size], { detached: true, stdio: ['ignore', fs.openSync(path.join(run, 'driver.log'), 'w'), fs.openSync(path.join(run, 'driver.log'), 'a')] });
    child.unref();
    for (let i = 0; i < 300 && !fs.existsSync(path.join(run, 'ready')); i++) await new Promise((r) => setTimeout(r, 100));
    if (!fs.existsSync(path.join(run, 'ready'))) throw new Error(`driver did not start: ${fs.readFileSync(path.join(run, 'driver.log'), 'utf8').slice(-600)}`);
    console.log(`GOAL: ${GOALS.find((g) => g.id === goalId).goal}`);
    return client('look', []);
  }
  return client();
})().catch((err) => { console.error(err.message); process.exit(1); });
