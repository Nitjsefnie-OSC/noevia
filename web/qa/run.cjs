#!/usr/bin/env node
// Runs browser scripts side by side and ends with one table: script, passed, failed, seconds.
//   npm run build && node qa/run.cjs v2-smoke v2-glass ...      without names: every script that scripts/qa-ci/skip.txt doesn't name
//   --jobs 4       so many at once (default 6, fewer when cores or memory are short)
//   --client       the client tests beside them, as one more row
//   --again        when all are done, the red ones once more with nothing beside them; both results are shown and the run stays red
//   --out <dir>    pictures and logs, one folder per script, emptied first (default qa-out; give two runs in one checkout one each)
//   --timeout 900  seconds one script may take
// The build comes from QA_DIST (default dist). PLAYWRIGHT_MODULE and QA_CHROME_PATH are found by themselves on the build host.
// The work is done in scripts/qa-ci/run.cjs, which CI starts too.
'use strict';
const fs = require('node:fs');
const path = require('node:path');

const WEB = path.join(__dirname, '..');
const env = process.env, scripts = [], usage = (why) => { console.error(`qa/run: ${why}; see the head of qa/run.cjs`); process.exit(2); };
const args = process.argv.slice(2);
const value = (name) => { const v = args.shift(); if (!v || v.startsWith('--')) usage(`${name} needs a value`); return v; };
const count = (name) => { const v = value(name); if (!/^[1-9]\d*$/.test(v)) usage(`${name} needs a number`); return v; };
let again = 'never';
while (args.length) {
  const a = args.shift();
  if (a === '--jobs') env.QA_JOBS = count(a);
  else if (a === '--timeout') env.QA_SCRIPT_TIMEOUT_S = count(a);
  else if (a === '--out') env.QA_SHOTS_ROOT = path.resolve(value(a));
  else if (a === '--client') env.QA_CLIENT_TESTS = '1';
  else if (a === '--again') again = 'alone';
  else if (a.startsWith('-')) usage(`unknown option ${a}`);
  else scripts.push(a);
}
/** The newest match of <dir>/<name starting with prefix>/<rest>. */
const find = (dir, prefix, rest) => {
  try { return fs.readdirSync(dir).filter((n) => n.startsWith(prefix)).sort().reverse().map((n) => path.join(dir, n, rest)).find((p) => fs.existsSync(p)); } catch { return undefined; }
};
const set = (name, v) => { if (!env[name] && v) env[name] = v; };
set('PLAYWRIGHT_MODULE', find('/cache/npm/_npx', '', 'node_modules/playwright'));
set('QA_CHROME_PATH', find('/cache/ms-playwright', 'chromium_headless_shell-', 'chrome-headless-shell-linux64/chrome-headless-shell'));
const libs = '/cache/ms-playwright/libs/x/usr/lib/x86_64-linux-gnu';
if (fs.existsSync(libs)) set('LD_LIBRARY_PATH', libs);
env.QA_DIST = path.resolve(env.QA_DIST || path.join(WEB, 'dist'));
set('QA_APP_ROOT', WEB);
set('QA_SHOTS_ROOT', path.join(env.QA_APP_ROOT, 'qa-out'));
env.QA_SCRIPTS = scripts.join(' ');
env.QA_AGAIN = again;
env.QA_KEEP = '1';
set('QA_SCRIPT_TIMEOUT_S', '900');
set('QA_DEADLINE_S', '7200');
require('../scripts/qa-ci/run.cjs');
