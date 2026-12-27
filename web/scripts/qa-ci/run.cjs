#!/usr/bin/env node
// Runs the browser QA scripts in qa/ side by side and prints one line per script:
//   pass <name> <passed> <failed> <seconds>  |  FAIL <name> <passed> <failed> <seconds>  <reason>  |  skipped <name>: <reason>
// A script that the time limit ended while every check so far had passed is red as well, but its reason says so: CUT OFF, not that something is wrong.
// By hand and on the build host, start it through qa/run.cjs, which finds the browser and the build; CI sets the environment itself.
// Every script has a server, a block of ports, a temp folder, a pictures folder and a log (<shots root>/<script>/log.txt) of its own.
// Every qa/*.cjs is accounted for: it runs, or it is named in scripts/qa-ci/skip.txt with the reason (a script that needs
// something CI cannot give). A skip entry whose script is gone, or without a reason, is an error, so the list cannot rot.
//
// A script passes only if ALL of these hold; anything else is a FAIL, so a failing script cannot pass unnoticed:
//   - it exited 0 within its time limit (a killed or timed-out script fails),
//   - it printed no line that starts with FAIL or "not ok" (the harness prints one per failed check),
//   - it printed at least one pass line: PASS ... (the harness), ok ..., "<name>: PASS", "N checks passed" or "...: passed"
//     (a script that checks nothing, or says nothing, is not a pass).
// QA_AGAIN says what happens to a failed script:
//   once   (default, CI) it is run once more at once if there is time; a pass on the second try is printed as such ("ONLY ON THE 2ND TRY")
//   never  nothing: what is red stays red
//   alone  when everything else is done, each red one runs again with nothing beside it, and both results are printed; the run stays red
//
// Environment (the workflow sets these; qa/v2-smoke.cjs shows what a script reads):
//   QA_DIST            built client the scripts serve (npm run build: dist/ with ui-v2.html and index.html)
//   PLAYWRIGHT_MODULE  the pinned playwright package               QA_CHROME_PATH   the browser binary
//   QA_APP_ROOT        the checkout under test (default: this one)
//   QA_SCRIPTS         optional list (space/comma separated) to run instead of the default set; skip.txt is then ignored
//   QA_SHOTS_ROOT      screenshots root (default qa-shots-ci); passing scripts' folders are removed, so only failures stay
//   QA_KEEP=1          keep the folders of passing scripts too
//   QA_CLIENT_TESTS=1  run the client tests (npm run test:client) beside the scripts, as one more row
//   QA_JOBS            scripts at once (default 6, fewer when cores or memory are short)   QA_SCRIPT_TIMEOUT_S  per script (default 240)   QA_DEADLINE_S  whole run (default 780)
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');

const ROOT = path.resolve(process.env.QA_APP_ROOT || path.join(__dirname, '../..')); // the tree under test (its qa/ is what runs)
const QA = path.join(ROOT, 'qa');
const SKIP_FILE = path.join(__dirname, 'skip.txt');
const num = (v, d) => (Number.isFinite(Number(v)) && Number(v) > 0 ? Number(v) : d);
// A script is a browser, a stub server and itself. On the build host 4 at once used 2.2 GB and 8 used 3.4 GB (Dec 25, 2026); up to three runs share the machine, so not more than 6 by itself.
const memory = Math.min(process.constrainedMemory?.() || Infinity, process.availableMemory?.() || os.freemem());
const ROOM = Math.max(1, Math.min(6, Math.floor(os.availableParallelism() / 2), Math.floor(memory / 1e9)));
const JOBS = num(process.env.QA_JOBS, ROOM);
const AGAIN = process.env.QA_AGAIN || 'once';
const CLIENT = 'client tests';
const SCRIPT_TIMEOUT_MS = num(process.env.QA_SCRIPT_TIMEOUT_S, 240) * 1000;
const DEADLINE_MS = Date.now() + num(process.env.QA_DEADLINE_S, 780) * 1000;
const SHOTS_ROOT = path.resolve(ROOT, process.env.QA_SHOTS_ROOT || 'qa-shots-ci');
const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]*\.cjs$/;
const PASS_LINE = /^(PASS|ok)\b|: (PASS|pass|passed|ok)\b|\bchecks? passed\b|\bQA passed\b/;

/** A refusal to run is red, and is written where a reviewer reads the run (a red run with no row is not proof of anything). */
function die(message) {
  console.error(`qa-ci: ${message}`);
  if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `### Browser QA did not run\n\n${message}\n`);
  process.exit(2);
}

function readSkips() {
  const skips = new Map();
  fs.readFileSync(SKIP_FILE, 'utf8').split('\n').forEach((raw, i) => {
    const line = raw.trim();
    if (!line || line.startsWith('#')) return;
    const m = /^(\S+)\s+(\S.*)$/.exec(line);
    if (!m || !NAME.test(m[1])) die(`${path.relative(ROOT, SKIP_FILE)}:${i + 1}: expected "<script>.cjs <reason>"`);
    if (skips.has(m[1])) die(`${path.relative(ROOT, SKIP_FILE)}:${i + 1}: ${m[1]} is listed twice`);
    skips.set(m[1], m[2]);
  });
  return skips;
}

const all = fs.readdirSync(QA).filter((f) => f.endsWith('.cjs')).sort();
const requested = (process.env.QA_SCRIPTS || '').split(/[\s,]+/).filter(Boolean)
  .map((s) => s.replace(/^qa\//, '')).map((s) => (s.endsWith('.cjs') ? s : `${s}.cjs`));
let toRun, skipped = [];
if (requested.length) {
  for (const n of requested) {
    if (!NAME.test(n)) die(`"${n}" is not a script name (letters, digits, dot, dash, underscore; ends in .cjs)`);
    if (!all.includes(n)) die(`qa/${n} does not exist in this checkout (take it from another ref with qa_ref)`);
  }
  toRun = [...new Set(requested)];
} else {
  const skips = readSkips();
  for (const n of skips.keys()) if (!all.includes(n)) die(`skip.txt names ${n}, which is not in qa/ (remove the entry)`);
  toRun = all.filter((n) => !skips.has(n));
  skipped = all.filter((n) => skips.has(n)).map((n) => [n, skips.get(n)]);
}
if (process.env.QA_CLIENT_TESTS === '1') toRun.unshift(CLIENT);
if (!toRun.length) die('nothing to run');
if (!['once', 'never', 'alone'].includes(AGAIN)) die(`QA_AGAIN is once, never or alone, not "${AGAIN}"`);
for (const v of ['QA_DIST', 'PLAYWRIGHT_MODULE', 'QA_CHROME_PATH']) if (!process.env[v]) die(`${v} is not set`);
if (!fs.existsSync(path.join(process.env.QA_DIST, 'index.html'))) die(`QA_DIST has no index.html: ${process.env.QA_DIST}`);

// Long ones start first, so none of them is left running by itself at the end (90 seconds and more on the build host, Dec 25, 2026, longest first).
// A script missing here only starts later.
const LONG = ['client tests', 'v2-settings-visible', 'v2-settings-controls-phone', 'v2-settings-controls-computer', 'v2-logo-styles', 'v2-overlays-l47', 'v2-themes', 'v2-novie-tab', 'v2-genui-cards', 'v2-soft-fonts', 'v2-phone-send-tap', 'v2-soft-light', 'v2-settings-consolidation', 'v2-sign-ins-give'];
const place = (n) => { const i = LONG.indexOf(n.replace(/\.cjs$/, '')); return i < 0 ? LONG.length : i; };
toRun.sort((a, b) => place(a) - place(b));
// The folder is emptied first, so it has to be one of ours (or empty): a wrong path must not cost anybody their files.
const MARK = path.join(SHOTS_ROOT, '.qa-run');
if (fs.existsSync(SHOTS_ROOT) && fs.readdirSync(SHOTS_ROOT).length && !fs.existsSync(MARK)) die(`${SHOTS_ROOT} holds something else; name an empty folder`);
fs.rmSync(SHOTS_ROOT, { recursive: true, force: true });
fs.mkdirSync(SHOTS_ROOT, { recursive: true });
fs.writeFileSync(MARK, '');

// Every script runs in a process group of its own (so a timeout can kill it and everything it started, its stub server included). If this runner is
// stopped instead (the job's time limit, Ctrl-C, a closed terminal), those groups would be left running, so they are all ended on the way out.
const live = new Set();
const reapAll = () => { for (const pid of live) { try { process.kill(-pid, 'SIGKILL'); } catch { /* gone */ } } live.clear(); };
process.on('exit', reapAll);
for (const [sig, code] of [['SIGTERM', 143], ['SIGINT', 130], ['SIGHUP', 129]]) process.on(sig, () => { reapAll(); process.exit(code); });

// The ports come from the tree under test; an older tree without the helper gets a number per script, as before.
const portsFile = path.join(QA, 'ports.cjs');
const { takeBlock } = fs.existsSync(portsFile) ? require(portsFile) : { takeBlock: (() => { let n = 0; return () => ({ first: 24000 + 4 * n++, release() {} }); })() };

/** The client tests with fewer files at once than when they have the machine to themselves. */
const clientTests = () => {
  const { scripts } = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
  return ['sh', ['-c', scripts['test:client'].replace(' --test ', ` --test --test-concurrency=${Math.max(2, Math.floor(os.availableParallelism() / 4))} `)]];
};

/** Runs one script; resolves { name, ok, reason, seconds, passed, failed, output }. */
function runScript(name, log = 'log.txt') {
  return new Promise((resolve) => {
    const shots = path.join(SHOTS_ROOT, name.replace(/\.cjs$/, '').replace(/ /g, '-'));
    fs.mkdirSync(shots, { recursive: true });
    const logFile = path.join(shots, log), out = fs.openSync(logFile, 'w');
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nqa-'));
    const block = takeBlock();
    const started = Date.now();
    const [cmd, args] = name === CLIENT ? clientTests() : [process.execPath, [path.join('qa', name)]];
    const env = { ...process.env, QA_RUNNER_PID: String(process.pid), QA_PORT: String(block.first), QA_SHOTS: shots, QA_OUT: shots, QA_SCREENSHOTS: shots, QA_SCREENSHOT: shots, QA_SHOT_ON_CLOSE: '1', CI: '1', TMPDIR: tmp };
    if (name === CLIENT) for (const k of Object.keys(env)) if (k.startsWith('QA_')) delete env[k]; // the tests start stubs of their own
    const child = spawn(cmd, args, { cwd: ROOT, detached: true, stdio: ['ignore', out, out], env });
    if (child.pid) live.add(child.pid);
    let timedOut = false, done = false;
    // No script may run past the run deadline (plus a few seconds), so the job's own time limit never cuts the table off.
    const limit = Math.min(SCRIPT_TIMEOUT_MS, Math.max(5000, DEADLINE_MS - Date.now() + 5000));
    const timer = setTimeout(() => { timedOut = true; try { process.kill(-child.pid, 'SIGKILL'); } catch { /* gone */ } }, limit);
    const finish = (code, signal) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      if (child.pid) { try { process.kill(-child.pid, 'SIGKILL'); } catch { /* nothing left */ } live.delete(child.pid); }
      block.release();
      fs.closeSync(out);
      // After a time limit the browser may still write in there: a folder left over must not cost the result, let alone the table.
      try { fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }); } catch (e) { console.log(`  left over: ${tmp} (${name}: ${e.code || e.message})`); }
      const output = fs.readFileSync(logFile, 'utf8'), lines = output.split('\n');
      const failLines = lines.filter((l) => /^\s*(FAIL\b|not ok\b)/.test(l));
      const passed = lines.filter((l) => /^\s*(PASS|ok)\b/.test(l)).length || lines.filter((l) => PASS_LINE.test(l.trim())).length;
      let reason = '';
      const cut = timedOut && !failLines.length && !code; // one that ended with an error of its own just then was not cut off
      if (cut) reason = `CUT OFF after ${Math.round(limit / 1000)}s: ${passed ? `${passed === 1 ? 'the one check' : `all ${passed} checks`} until then passed` : 'no check was done yet'}, the rest was not seen`;
      else if (timedOut) reason = `timed out after ${Math.round(limit / 1000)}s${code ? ` (exit code ${code})` : ''}`;
      else if (signal) reason = `killed by ${signal}`;
      else if (code !== 0) reason = `exit code ${code}`;
      else if (failLines.length) reason = 'exit 0 but printed a FAIL line';
      else if (!passed) reason = 'exit 0 but printed no PASS line (it checked nothing, or uses another output format)';
      if (failLines.length) reason += `; ${failLines[0].trim().slice(0, 200)}`;
      resolve({ name, ok: !reason, cut, reason, seconds: Math.round((Date.now() - started) / 1000), passed, failed: failLines.length, output });
    };
    child.on('error', (e) => { fs.writeSync(out, `\nspawn error: ${e.message}\n`); finish(1, null); });
    child.on('exit', finish);
  });
}

async function runWithRetry(name) {
  const first = await runScript(name);
  // A script that fails is run once more if there is time: a hiccup under load passes the second time and is printed as
  // such (never hidden); a real failure fails both times and the run is red.
  if (first.ok || AGAIN !== 'once' || DEADLINE_MS - Date.now() < 120000) return first;
  const second = await runScript(name, 'log-2.txt');
  if (second.ok) return { ...second, flaky: first.reason };
  // Only cut off is what was cut off both times: a real failure at the first try is the result, whatever the second one ran out of.
  if (second.cut && !first.cut) return { ...first, reason: `${first.reason} (second try: ${second.reason})` };
  return { ...second, reason: `${second.reason} (first try: ${first.reason})` };
}

(async () => {
  const began = Date.now();
  const results = new Map();
  const queue = [...toRun];
  await Promise.all(Array.from({ length: Math.min(JOBS, queue.length, Math.max(1, os.cpus().length * 2)) }, async () => {
    while (queue.length) {
      const name = queue.shift();
      if (Date.now() >= DEADLINE_MS) { results.set(name, { name, ok: false, reason: 'not run: the run deadline passed', seconds: 0, passed: 0, failed: 0, output: '' }); continue; }
      const r = await runWithRetry(name);
      results.set(name, r);
      if (r.ok && process.env.QA_KEEP !== '1') fs.rmSync(path.join(SHOTS_ROOT, name.replace(/\.cjs$/, '').replace(/ /g, '-')), { recursive: true, force: true });
      // Progress as it happens, so a hung run shows where it stopped.
      console.log(`  done ${name}: ${r.ok ? 'pass' : r.cut ? 'CUT OFF' : 'FAIL'} (${r.seconds}s)`);
    }
  }));
  if (AGAIN === 'alone') for (const r of [...results.values()].filter((x) => !x.ok)) {
    r.again = await runScript(r.name, 'log-alone.txt');
    if (!r.again.ok && !r.again.cut) r.cut = false; // alone it really fails
    console.log(`  again, alone ${r.name}: ${r.again.ok ? 'pass' : 'FAIL'} (${r.again.seconds}s)`);
  }

  console.log('\n===== browser QA results =====');
  const rows = [...toRun.map((n) => results.get(n)), ...skipped.map(([name, reason]) => ({ name, skip: reason }))].sort((a, b) => a.name.localeCompare(b.name));
  const width = Math.max(...toRun.map((n) => n.length));
  const row = (state, r, note) => console.log(`${state.padEnd(8)}${r.name.replace(/\.cjs$/, '').padEnd(width)} ${String(r.passed).padStart(7)} ${String(r.failed).padStart(7)} ${String(r.seconds).padStart(8)}${note ? `  ${note}` : ''}`);
  console.log(`${''.padEnd(8)}${'script'.padEnd(width)}  passed  failed  seconds`);
  for (const r of rows) {
    if (r.skip) { if (!requested.length) console.log(`skipped ${r.name}: ${r.skip}`); continue; }
    row(r.ok ? 'pass' : 'FAIL', r, r.flaky ? `ONLY ON THE 2ND TRY, first try: ${r.flaky}` : r.reason);
    if (r.again) row(' alone', { ...r.again, name: `  ${r.again.ok ? 'pass' : 'FAIL'} when run alone` }, r.again.reason);
  }
  const failed = rows.filter((r) => !r.skip && !r.ok);
  const passed = rows.filter((r) => !r.skip && r.ok);
  const flaky = passed.filter((r) => r.flaky).length;
  const cut = failed.filter((r) => r.cut).length;
  const total = `${passed.length} passed${flaky ? ` (${flaky} only on a second try)` : ''}, ${failed.length} failed${cut ? ` (${cut} of them only cut off)` : ''}, ${skipped.length} skipped, ${rows.length} scripts, ${Math.round((Date.now() - began) / 1000)} seconds, ${JOBS} at once`;
  console.log(`\n${total}`);
  if (process.env.GITHUB_STEP_SUMMARY) {
    const md = [`### Browser QA: ${total}`, '', '| script | result |', '|---|---|',
      ...rows.map((r) => `| ${r.name} | ${r.skip ? `skipped: ${r.skip}` : r.ok ? `pass (${r.passed} checks${r.flaky ? `; only on the 2nd try, first try: ${r.flaky.replace(/\|/g, '\\|')}` : ''})` : `${r.cut ? '' : '**FAIL**: '}${r.reason.replace(/^CUT OFF/, '**CUT OFF**').replace(/\|/g, '\\|')}`} |`)].join('\n');
    fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${md}\n`);
  }

  for (const r of failed) {
    console.log(`\n::group::output of failed ${r.name}`);
    console.log(r.output.split('\n').slice(-60).join('\n'));
    console.log('::endgroup::');
  }
  process.exit(failed.length ? 1 : 0);
})();
