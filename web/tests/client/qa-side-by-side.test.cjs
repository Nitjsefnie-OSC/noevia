'use strict';
// The browser scripts run side by side, also from two checkouts at once. On Dec 24, 2026 two runs met on port 31881 and one of them checked the
// other one's server. So: no script names a port, a port belongs to one script for as long as it runs, and the runner hides nothing.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const QA = path.join(__dirname, '../../qa'), PORTS = path.join(QA, 'ports.cjs');

test('no browser script names a port or looks for one by itself', () => {
  const servers = new Set(['ports.cjs', 'v2-stub-server.cjs', 'novie-screen-stub.cjs', 'novie-tab-stub.cjs', 'mail-stub.cjs', 'live-proxy.cjs']);
  const wrong = [];
  for (const f of fs.readdirSync(QA).filter((n) => n.endsWith('.cjs') && !servers.has(n))) {
    const src = fs.readFileSync(path.join(QA, f), 'utf8');
    for (const [what, re] of [['a fixed port', /\bport\s*=\s*(?:Number\([^)]*\|\|\s*)?\d{4,5}\b/i], ['a fixed address', /(?:goto|fetch|flow|phone|desktop|base *=)[^;\n]*(?:127\.0\.0\.1|localhost):\d{4}/i],
      ['a fixed port for a stub', /\b(?:run|startStub|withStub)\(\s*\d{4,5}\b/], ['a port of the system', /\.listen\(0\b/], ['a port counted from another one', /\bport\s*\+\s*\d/i]]) if (re.test(src)) wrong.push(`${f}: ${what}`);
    if (/v2-stub-server\.cjs['"]\), String\(/.test(src) && !/require\('\.\/ports\.cjs'\)/.test(src)) wrong.push(`${f}: no takePort()`);
  }
  assert.deepEqual(wrong, [], 'use takePort() from qa/ports.cjs');
});

const holder = () => new Promise((resolve, reject) => {
  const env = { ...process.env }; delete env.QA_PORT;
  const child = spawn(process.execPath, ['-e', `const { takePort } = require(${JSON.stringify(PORTS)}); console.log(JSON.stringify([takePort(), takePort(), takePort()])); setInterval(() => {}, 1000)`], { env, stdio: ['ignore', 'pipe', 'inherit'] });
  child.once('error', reject);
  child.stdout.once('data', (d) => resolve({ child, ports: JSON.parse(d) }));
});

test('scripts running at the same time never share a port, and a killed one gives its block back', async () => {
  const all = await Promise.all(Array.from({ length: 12 }, holder));
  try {
    const ports = all.flatMap((h) => h.ports);
    assert.equal(new Set(ports).size, ports.length, `each port once: ${ports}`);
    // The first port of the block (one below the first handed out) is held for as long as the script lives.
    const net = require('node:net');
    const taken = (port) => new Promise((r) => { const s = net.createServer(); s.once('error', () => r(true)); s.listen(port, () => s.close(() => r(false))); });
    assert.equal(await taken(ports[0] - 1), true, 'held while the script runs');
    const gone = new Promise((r) => all[0].child.once('exit', r));
    all[0].child.kill('SIGKILL'); await gone;
    assert.equal(await taken(ports[0] - 1), false, 'free once it is gone');
  } finally { for (const h of all) h.child.kill('SIGKILL'); }
});

test('a port that somebody holds on this machine only (127.0.0.1, as the stubs do) is not free', async () => {
  // On a Mac looking without a host misses it, and the script would talk to somebody else's server.
  const net = require('node:net');
  const other = await new Promise((r) => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => r(s)); });
  const { port } = other.address();
  try {
    const r = spawnSync(process.execPath, ['-e', `console.log(require(${JSON.stringify(PORTS)}).takePort())`], { env: { ...process.env, QA_PORT: String(port) }, encoding: 'utf8', timeout: 30000 });
    assert.equal(r.status, 0, r.stderr);
    assert.notEqual(Number(r.stdout), port, 'the taken one was handed out');
  } finally { other.close(); }
});

/** A made-up tree with these scripts, run by qa/run.cjs. */
function run(scripts, args = [], more = null) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-run-'));
  fs.mkdirSync(path.join(root, 'qa')); fs.mkdirSync(path.join(root, 'dist')); fs.writeFileSync(path.join(root, 'dist/index.html'), '');
  fs.copyFileSync(PORTS, path.join(root, 'qa/ports.cjs'));
  for (const [name, src] of Object.entries(scripts)) fs.writeFileSync(path.join(root, 'qa', `${name}.cjs`), src);
  const env = { ...process.env, QA_APP_ROOT: root, QA_DIST: path.join(root, 'dist'), PLAYWRIGHT_MODULE: 'none', QA_CHROME_PATH: 'none' };
  for (const k of ['QA_PORT', 'QA_SHOTS_ROOT', 'QA_JOBS', 'QA_AGAIN']) delete env[k];
  // `more`: the runner itself with this environment, as CI starts it. There a failed script gets a second try.
  const r = more ? spawnSync(process.execPath, [path.join(QA, '../scripts/qa-ci/run.cjs')], { env: { ...env, QA_SCRIPTS: Object.keys(scripts).join(' '), ...more }, encoding: 'utf8', timeout: 60000 })
    : spawnSync(process.execPath, [path.join(QA, 'run.cjs'), ...Object.keys(scripts), ...args], { env, encoding: 'utf8', timeout: 60000 });
  return { ...r, root, end: () => fs.rmSync(root, { recursive: true, force: true }) };
}
const line = (r, name) => r.stdout.split('\n').find((l) => new RegExp(`^(pass|FAIL) +${name} `).test(l)) || '';

test('the runner runs them at the same time, each with its own port, folder and log', () => {
  // Each one waits until it sees the other: one after the other they would both fail.
  const meet = (me, other) => `const fs = require('fs'), path = require('path'); const { takePort } = require('./ports.cjs');
    fs.writeFileSync(path.join(__dirname, '${me}.here'), ''); const t = Date.now();
    const i = setInterval(() => { const met = fs.existsSync(path.join(__dirname, '${other}.here')); if (!met && Date.now() - t < 10000) return; clearInterval(i);
      console.log((met ? 'PASS' : 'FAIL') + ': met'); console.log('PASS: port ' + takePort() + ' shots ' + process.env.QA_SHOTS + ' tmp ' + process.env.TMPDIR); }, 20);`;
  const r = run({ one: meet('one', 'two'), two: meet('two', 'one') }, ['--jobs', '2']);
  try {
    assert.equal(r.status, 0, r.stdout + r.stderr);
    for (const n of ['one', 'two']) assert.match(line(r, n), /^pass +\w+ +2 +0 +\d+$/);
    const logs = ['one', 'two'].map((n) => /port (\d+) shots (\S+) tmp (\S+)/.exec(fs.readFileSync(path.join(r.root, 'qa-out', n, 'log.txt'), 'utf8')));
    for (const i of [1, 2, 3]) assert.notEqual(logs[0][i], logs[1][i]);
  } finally { r.end(); }
});

test('a red script is not repeated in silence; --again shows both results and stays red', () => {
  const once = `const fs = require('fs'), f = __filename + '.ran'; const n = fs.existsSync(f); fs.appendFileSync(f, 'x');
    console.log('PASS: a'); console.log((n ? 'PASS' : 'FAIL') + ': b'); process.exit(n ? 0 : 1);`;
  const plain = run({ shaky: once });
  try {
    assert.equal(plain.status, 1);
    assert.match(line(plain, 'shaky'), /^FAIL +shaky +1 +1 +\d+ .*FAIL: b/);
    assert.equal(fs.readFileSync(path.join(plain.root, 'qa/shaky.cjs.ran'), 'utf8'), 'x', 'ran once');
  } finally { plain.end(); }
  const again = run({ shaky: once }, ['--again']);
  try {
    assert.equal(again.status, 1, 'still red');
    assert.match(line(again, 'shaky'), /^FAIL +shaky +1 +1 /);
    assert.match(again.stdout, /alone +pass when run alone +2 +0 /);
  } finally { again.end(); }
});

test('a script that dies, or checks nothing, is red', () => {
  const r = run({ dead: "console.log('PASS: a'); process.kill(process.pid, 'SIGKILL')", mute: '' });
  try {
    assert.equal(r.status, 1);
    assert.match(line(r, 'dead'), /^FAIL .*killed by SIGKILL/);
    assert.match(line(r, 'mute'), /^FAIL .*no PASS line/);
  } finally { r.end(); }
});

test('a script that the time limit ends while all its checks had passed is red, and is said to be cut off; one with a failed check is not', () => {
  const r = run({ slow: "console.log('PASS: a'); console.log('PASS: b'); setInterval(() => {}, 1000)", wrong: "console.log('PASS: a'); console.log('FAIL: b'); setInterval(() => {}, 1000)", none: 'setInterval(() => {}, 1000)' }, ['--jobs', '3', '--timeout', '2']);
  try {
    assert.equal(r.status, 1, 'still red');
    assert.match(line(r, 'slow'), /^FAIL +slow +2 +0 +\d+ +CUT OFF after 2s: all 2 checks until then passed/);
    assert.match(line(r, 'none'), /^FAIL +none +0 +0 +\d+ +CUT OFF after 2s: no check was done yet/);
    assert.match(line(r, 'wrong'), /^FAIL +wrong +1 +1 +\d+ +timed out after 2s; FAIL: b/); assert.doesNotMatch(line(r, 'wrong'), /CUT OFF/);
    assert.match(r.stdout, /done slow\.cjs: CUT OFF/); assert.match(r.stdout, /0 passed, 3 failed \(2 of them only cut off\)/);
  } finally { r.end(); }
});

test('with a second try, only what was cut off both times is said to be cut off: a real failure at one of them comes first', () => {
  // What each does at its first try, and at its second.
  const HANGS = "console.log('PASS: a'); setInterval(() => {}, 1000);", FAILS = "console.log('PASS: a'); console.log('FAIL: b'); process.exit(1);";
  const tries = (first, second) => `const fs = require('fs'), f = __filename + '.ran'; if (!fs.existsSync(f)) { fs.writeFileSync(f, ''); ${first} } else { ${second} }`;
  const summary = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'qa-sum-')), 'summary.md');
  const r = run({ failscut: tries(FAILS, HANGS), cutfails: tries(HANGS, FAILS), cutcut: tries(HANGS, HANGS), dies: "setTimeout(() => process.exit(3), 300); console.log('PASS: a')" }, [], { QA_AGAIN: 'once', QA_SCRIPT_TIMEOUT_S: '2', QA_JOBS: '4', GITHUB_STEP_SUMMARY: summary });
  try {
    assert.equal(r.status, 1, r.stderr);
    assert.match(line(r, 'failscut'), /^FAIL +failscut +1 +1 +\d+ +exit code 1; FAIL: b \(second try: CUT OFF after 2s: the one check until then passed/);
    assert.match(line(r, 'cutfails'), /^FAIL +cutfails +1 +1 +\d+ +exit code 1; FAIL: b \(first try: CUT OFF/);
    assert.match(line(r, 'cutcut'), /^FAIL +cutcut +1 +0 +\d+ +CUT OFF after 2s: .*\(first try: CUT OFF after 2s/);
    for (const [n, what] of [['failscut', 'FAIL'], ['cutfails', 'FAIL'], ['cutcut', 'CUT OFF'], ['dies', 'FAIL']]) assert.match(r.stdout, new RegExp(`done ${n}\\.cjs: ${what} `));
    assert.match(r.stdout, /0 passed, 4 failed \(1 of them only cut off\)/);
    const md = fs.readFileSync(summary, 'utf8'); assert.match(md, /failscut\.cjs \| \*\*FAIL\*\*: exit code 1/); assert.match(md, /cutcut\.cjs \| \*\*CUT OFF\*\* after 2s/);
  } finally { r.end(); fs.rmSync(path.dirname(summary), { recursive: true, force: true }); }
});

test('the three scripts about Settings are the whole of it: measuring, the controls on a phone, the controls on a computer', () => {
  const src = (n) => fs.readFileSync(path.join(QA, `${n}.cjs`), 'utf8');
  assert.match(src('v2-settings-visible'), /process\.env\.QA_PART \|\| 'measure'\)/);
  for (const size of ['phone', 'computer']) { assert.match(src(`v2-settings-controls-${size}`), new RegExp(`QA_PART = 'controls'; process\\.env\\.QA_SIZE = '${size}';\\nrequire\\('\\./v2-settings-visible\\.cjs'\\)`)); }
  const skip = fs.readFileSync(path.join(QA, '../scripts/qa-ci/skip.txt'), 'utf8'); assert.doesNotMatch(skip, /v2-settings-(?:visible|controls)/);
});

test('a pictures folder with somebody else’s files in it is left alone', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-mine-'));
  fs.writeFileSync(path.join(dir, 'letter.txt'), 'x');
  const r = run({ fine: "console.log('PASS: a')" }, ['--out', dir]);
  try { assert.equal(r.status, 2); assert.ok(fs.existsSync(path.join(dir, 'letter.txt'))); } finally { r.end(); fs.rmSync(dir, { recursive: true, force: true }); }
});

test('the long ones start first', () => {
  const say = "const fs = require('fs'), path = require('path'); const log = (w) => fs.appendFileSync(path.join(__dirname, 'when'), path.basename(__filename, '.cjs') + ' ' + w + '\\n'); log('in'); setTimeout(() => { log('out'); console.log('PASS: a'); }, 150);";
  const r = run({ short: say, 'v2-themes': say, last: say }, ['--jobs', '2']);
  try {
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const when = fs.readFileSync(path.join(r.root, 'qa/when'), 'utf8').trim().split('\n');
    assert.ok(when.indexOf('v2-themes in') < when.indexOf('last in'), when.join(', '));
  } finally { r.end(); }
});

test('every file in qa/ is a script or is named as something else', () => {
  const skip = fs.readFileSync(path.join(QA, '../scripts/qa-ci/skip.txt'), 'utf8').split('\n').map((l) => l.split(' ')[0]);
  const silent = fs.readdirSync(QA).filter((f) => f.endsWith('.cjs') && !skip.includes(f) && !/PASS/.test(fs.readFileSync(path.join(QA, f), 'utf8')));
  assert.deepEqual(silent, [], 'never prints PASS: name it in scripts/qa-ci/skip.txt');
});

// Root removes every folder, so there the case can't be made: a release image runs its tests as root. The page run on the build host doesn't.
const ROOT = process.getuid?.() === 0 && 'root can remove any folder';
test('a temp folder that cannot be removed costs neither the result nor the table', { skip: ROOT }, () => {
  // As after a time limit, when the browser still writes into it.
  const r = run({ stuck: "const fs = require('fs'), d = process.env.TMPDIR + '/held'; fs.mkdirSync(d); fs.writeFileSync(d + '/x', ''); fs.chmodSync(d, 0o500); console.log('PASS: a')", fine: "console.log('PASS: a')" }, ['--jobs', '1']);
  const left = /left over: (\S+)/.exec(r.stdout)?.[1];
  try {
    assert.match(line(r, 'stuck'), /^pass +stuck +1 +0 /, r.stdout + r.stderr);
    assert.match(line(r, 'fine'), /^pass /);
    assert.equal(r.status, 0);
    assert.ok(left && fs.existsSync(left), 'the folder left over is named');
  } finally { if (left) { fs.chmodSync(path.join(left, 'held'), 0o700); fs.rmSync(left, { recursive: true, force: true }); } r.end(); }
});
