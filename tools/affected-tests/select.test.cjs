'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const {
  selectAffectedTests,
  buildRustGraph,
  parseCargoToml,
  BASE_PAGE_ROOMS,
} = require('./select.cjs');

const REPO_ROOT = path.resolve(__dirname, '..', '..');
const SELECT_CLI = path.join(__dirname, 'select.cjs');

function makeTempFixture(files) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'affected-tests-'));
  for (const [rel, content] of Object.entries(files)) {
    const abs = path.join(dir, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content, 'utf8');
  }
  return dir;
}

function cleanup(dir) {
  fs.rmSync(dir, { recursive: true, force: true });
}

test('empty diff in working mode returns no_changes cleanly', () => {
  const res = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: [] });
  assert.equal(res.fullRun, false);
  assert.equal(res.reason, 'no_changes');
  assert.deepEqual(res.fullRunReasons, []);
  assert.equal(res.web.typecheck, false);
  assert.equal(res.web.clientFull, false);
  assert.deepEqual(res.web.clientTests, []);
  assert.deepEqual(res.web.pageRooms, []);
  assert.equal(res.core.serverFull, false);
  assert.deepEqual(res.core.serverTests, []);
  assert.equal(res.rust.workspaceFull, false);
  assert.deepEqual(res.rust.packages, []);
  assert.deepEqual(res.services, []);
  assert.deepEqual(res.commands, []);
});

test('--mode release ALWAYS forces fullRun even with empty diff or narrow file', () => {
  for (const files of [[], ['web/tests/client/v2-genui-flow.test.cjs'], ['rs/crates/diary-score-gap/src/lib.rs']]) {
    const res = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'release', files });
    assert.equal(res.fullRun, true);
    assert.equal(res.mode, 'release');
    assert.ok(res.fullRunReasons.some((r) => r.code === 'mode_release'));
    assert.equal(res.web.clientFull, true);
    assert.equal(res.core.serverFull, true);
    assert.equal(res.rust.workspaceFull, true);
    assert.ok(res.commands.length > 0);
  }
});

test('single web component edit in isolated fixture picks targeted client tests + typecheck and skips Rust & core', () => {
  const dir = makeTempFixture({
    'web/src/v2/components/WidgetFoo.tsx': 'export function WidgetFoo() { return null; }\n',
    'web/src/v2/components/WidgetBar.tsx': 'import { WidgetFoo } from "./WidgetFoo"; export const Bar = () => WidgetFoo();\n',
    'web/src/v2/components/Unrelated.tsx': 'export const Unrelated = () => null;\n',
    'web/tests/client/widget-foo.test.cjs': "const mod = require('../../src/v2/components/WidgetFoo.tsx');\n",
    'web/tests/client/widget-bar.test.cjs': "const x = await ssr('/src/v2/components/WidgetBar.tsx');\n",
    'web/tests/client/unrelated.test.cjs': "const u = await ssr('/src/v2/components/Unrelated.tsx');\n",
    'web/qa/v2-widget-foo.cjs': "// QA room for widget-foo\n",
    'web/qa/v2-other-room.cjs': "// unrelated room\n",
  });
  try {
    const res = selectAffectedTests({ repoRoot: dir, files: ['web/src/v2/components/WidgetFoo.tsx'] });
    assert.equal(res.fullRun, false);
    assert.equal(res.web.typecheck, true);
    assert.equal(res.web.clientFull, false);
    assert.deepEqual(res.web.clientTests, [
      'web/tests/client/widget-bar.test.cjs',
      'web/tests/client/widget-foo.test.cjs',
    ]);
    assert.deepEqual(res.web.pageRooms, ['v2-widget-foo']);
    assert.equal(res.core.serverFull, false);
    assert.deepEqual(res.core.serverTests, []);
    assert.equal(res.rust.workspaceFull, false);
    assert.deepEqual(res.rust.packages, []);
  } finally {
    cleanup(dir);
  }
});

test('real web component edit (WorkspaceBar.tsx) returns targeted tests + typecheck + page rooms and skips Rust & core', () => {
  const res = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['web/src/v2/shell/WorkspaceBar.tsx'] });
  assert.equal(res.fullRun, false);
  assert.equal(res.web.typecheck, true);
  assert.equal(res.web.clientFull, false);
  assert.ok(res.web.clientTests.includes('web/tests/client/v2-workspace-switcher.test.cjs'));
  assert.ok(res.web.pageRooms.includes('v2-workspace-switcher'));
  assert.equal(res.core.serverFull, false);
  assert.deepEqual(res.core.serverTests, []);
  assert.equal(res.rust.workspaceFull, false);
  assert.deepEqual(res.rust.packages, []);
});

test('real web core entry edit (main.tsx) escalates to full web:client + base 4 page rooms', () => {
  const res = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['web/src/v2/main.tsx'] });
  assert.equal(res.fullRun, false);
  assert.equal(res.web.typecheck, true);
  assert.equal(res.web.clientFull, true);
  for (const room of BASE_PAGE_ROOMS) {
    assert.ok(res.web.pageRooms.includes(room), `missing base room ${room}`);
  }
  assert.ok(res.escalationReasons.some((r) => r.code === 'web_core_entry'));
  assert.equal(res.rust.workspaceFull, false);
  assert.deepEqual(res.rust.packages, []);
});

test('direct web test file and page room edits select only those files', () => {
  const t = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['web/tests/client/v2-genui-flow.test.cjs'] });
  assert.equal(t.fullRun, false);
  assert.equal(t.web.typecheck, false);
  assert.deepEqual(t.web.clientTests, ['web/tests/client/v2-genui-flow.test.cjs']);
  assert.deepEqual(t.web.pageRooms, []);

  const r = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['web/qa/v2-appearance-page.cjs'] });
  assert.equal(r.fullRun, false);
  assert.equal(r.web.typecheck, false);
  assert.deepEqual(r.web.clientTests, []);
  assert.deepEqual(r.web.pageRooms, ['v2-appearance-page']);
});

test('real Rust leaf crate edit selects crate + exact transitive reverse dependents and skips web/core', () => {
  const graph = buildRustGraph(REPO_ROOT);
  assert.ok(graph.pkgToInfo.size >= 190, `expected >=190 workspace members, got ${graph.pkgToInfo.size}`);

  // Confirm duplicate dir names resolve to their [package] name, not [[bin]] name.
  assert.equal(graph.dirToPkg.get(path.resolve(REPO_ROOT, 'rs/crates/model-autoconfig')), 'model-autoconfig');
  assert.equal(graph.dirToPkg.get(path.resolve(REPO_ROOT, 'rs/bins/model-autoconfig')), 'model-autoconfig-cli');

  // Verify transitive reverse deps independently from the parsed workspace graph.
  const res = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['rs/crates/diary-score-gap/src/lib.rs'] });
  assert.equal(res.fullRun, false);
  assert.equal(res.rust.workspaceFull, false);
  assert.ok(res.rust.packages.includes('diary-score-gap'));
  assert.ok(res.rust.packages.includes('diary-answer'));
  assert.ok(res.rust.packages.includes('diary-core'));
  assert.ok(res.rust.packages.includes('noevia-diary'));
  assert.ok(res.rust.packages.length < 20, 'should stay well below whole workspace');
  assert.equal(res.web.typecheck, false);
  assert.deepEqual(res.web.clientTests, []);
  assert.equal(res.core.serverFull, false);
  assert.deepEqual(res.core.serverTests, []);

  // Ensure every generated command targets the exact -p flags.
  const cargoCmd = res.commands.find((c) => c.includes('cargo nextest run'));
  assert.ok(cargoCmd, 'expected cargo nextest command');
  for (const pkg of res.rust.packages) {
    assert.ok(cargoCmd.includes(`-p ${pkg}`), `missing -p ${pkg} in ${cargoCmd}`);
  }
});

test('parseCargoToml handles [target.*.dependencies], dev-dependencies, and inline comments', () => {
  const parsed = parseCargoToml(`
[package]
name = "sample-pkg" # comment

[[bin]]
name = "sample-bin"

[dependencies]
alpha = { path = "../alpha" } # inline comment
beta = "1.0"

[dev-dependencies]
gamma = { path = "../gamma", package = "gamma-real" }

[target.'cfg(unix)'.dependencies]
delta = { path = "../delta" }
`);
  assert.equal(parsed.packageName, 'sample-pkg');
  assert.deepEqual(parsed.pathDeps, [
    { path: '../alpha', package: null },
    { path: '../gamma', package: 'gamma-real' },
    { path: '../delta', package: null },
  ]);
});

test('real core server module edit picks matching core tests and skips web/Rust', () => {
  const res = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['core/server/chat-export.cjs'] });
  assert.equal(res.fullRun, false);
  assert.equal(res.core.serverFull, false);
  assert.ok(res.core.serverTests.includes('core/server/chat-export.test.cjs'));
  assert.ok(res.core.serverTests.length < 60, `expected bounded set, got ${res.core.serverTests.length}`);
  assert.equal(res.web.typecheck, false);
  assert.deepEqual(res.web.clientTests, []);
  assert.equal(res.rust.workspaceFull, false);
  assert.deepEqual(res.rust.packages, []);
});

test('core server entry edit (index.cjs) escalates to full core:server', () => {
  const res = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['core/server/index.cjs'] });
  assert.equal(res.fullRun, false);
  assert.equal(res.core.serverFull, true);
  assert.ok(res.escalationReasons.some((r) => r.code === 'core_entry'));
});

test('core server >60 matches threshold escalates to full core:server', () => {
  const files = { 'core/server/leaf.cjs': 'module.exports = 1;\n' };
  for (let i = 0; i < 62; i++) {
    files[`core/server/t${i}.test.cjs`] = "require('./leaf.cjs');\n";
  }
  const dir = makeTempFixture(files);
  try {
    const res = selectAffectedTests({ repoRoot: dir, files: ['core/server/leaf.cjs'] });
    assert.equal(res.fullRun, false);
    assert.equal(res.core.serverFull, true);
    assert.ok(res.escalationReasons.some((r) => r.code === 'core_threshold_exceeded'));
  } finally {
    cleanup(dir);
  }
});

test('web >80 client tests threshold escalates to clientFull + base 4 page rooms', () => {
  const files = { 'web/src/v2/components/BigShared.tsx': 'export const BigShared = () => null;\n' };
  for (let i = 0; i < 82; i++) {
    files[`web/tests/client/t${i}.test.cjs`] = "ssr('/src/v2/components/BigShared.tsx');\n";
  }
  const dir = makeTempFixture(files);
  try {
    const res = selectAffectedTests({ repoRoot: dir, files: ['web/src/v2/components/BigShared.tsx'] });
    assert.equal(res.fullRun, false);
    assert.equal(res.web.clientFull, true);
    assert.deepEqual(res.web.pageRooms, [...BASE_PAGE_ROOMS].sort());
    assert.ok(res.escalationReasons.some((r) => r.code === 'web_threshold_exceeded'));
  } finally {
    cleanup(dir);
  }
});

test('shared lockfiles, Dockerfiles, contracts, auth paths, and unknown files ALWAYS force fullRun', () => {
  const triggers = [
    ['package.json', 'shared_config'],
    ['package-lock.json', 'shared_config'],
    ['Cargo.toml', 'shared_config'],
    ['Cargo.lock', 'shared_config'],
    ['rs/Cargo.toml', 'shared_config'],
    ['rs/Cargo.lock', 'shared_config'],
    ['build/web.Dockerfile', 'shared_config'],
    ['compose.yaml', 'shared_config'],
    ['compose.embed.yaml', 'shared_config'],
    ['release/versions.lock', 'shared_config'],
    ['web/package.json', 'shared_config'],
    ['web/package-lock.json', 'shared_config'],
    ['web/tsconfig.json', 'shared_config'],
    ['web/vite.v2.config.ts', 'shared_config'],
    ['core/server/package.json', 'shared_config'],
    ['core/server/dav-parse.lock', 'shared_config'],
    ['core/contracts/http.json', 'shared_config'],
    ['rs/contracts/http/corpus/exchanges/000001.json', 'shared_config'],
    ['web/tests/hermetic-network.cjs', 'shared_config'],
    ['web/qa/ports.cjs', 'shared_config'],
    ['web/qa/v2-stub-server.cjs', 'shared_config'],
    ['deploy/tools/release.sh', 'shared_config'],
    ['deploy/release-kit/manifest.json', 'shared_config'],
    ['core/server/auth.cjs', 'sensitive_path'],
    ['core/server/device-auth.cjs', 'sensitive_path'],
    ['web/src/v2/lib/sign-in-gives.ts', 'sensitive_path'],
    ['web/src/shared/account-session.ts', 'sensitive_path'],
    ['rs/crates/server-auth/src/lib.rs', 'sensitive_path'],
    ['core/server/cookie-jar.cjs', 'sensitive_path'],
    ['core/server/csrf-check.cjs', 'sensitive_path'],
    ['core/server/security-headers.cjs', 'sensitive_path'],
    ['some/unknown/mystery.txt', 'unmapped_path'],
  ];

  for (const [file, expectedCode] of triggers) {
    const res = selectAffectedTests({ repoRoot: REPO_ROOT, files: [file] });
    assert.equal(res.fullRun, true, `expected fullRun=true for ${file}`);
    assert.ok(
      res.fullRunReasons.some((r) => r.code === expectedCode && r.file === file),
      `expected reason ${expectedCode} for ${file}, got ${JSON.stringify(res.fullRunReasons)}`,
    );
  }
});

test('non-auth word "authority" does not falsely trigger sensitive_path fullRun', () => {
  const res = selectAffectedTests({
    repoRoot: REPO_ROOT,
    files: ['core/server/benchmark-sweep-guard-authority.test.cjs'],
  });
  assert.equal(res.fullRun, false);
  assert.deepEqual(res.core.serverTests, ['core/server/benchmark-sweep-guard-authority.test.cjs']);
});

test('services/diary forces diary + full core server; services/model-manager adds model-manager crates', () => {
  const diary = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['services/diary/README.md'] });
  assert.equal(diary.fullRun, false);
  assert.deepEqual(diary.services, ['diary']);
  assert.equal(diary.core.serverFull, true);

  const mm = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['services/model-manager/README.md'] });
  assert.equal(mm.fullRun, false);
  assert.deepEqual(mm.services, ['model-manager']);
  assert.ok(mm.rust.packages.includes('model-manager-proxy'));
  assert.ok(mm.rust.packages.includes('noevia-model-manager'));
  assert.ok(mm.rust.packages.includes('noevia-server'));
});

test('planted fault check: real web/src, core/server, and rs/crates files include the tests that cover them', () => {
  // Real web file covered by v2-genui-flow.test.cjs via genui-schema-loader.cjs
  const webCheck = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['web/src/v2/genui/flow.ts'] });
  assert.equal(
    webCheck.web.clientFull || webCheck.web.clientTests.includes('web/tests/client/v2-genui-flow.test.cjs'),
    true,
    'web/src/v2/genui/flow.ts must be covered by v2-genui-flow.test.cjs or clientFull',
  );

  // Real web file with targeted (non-full) selection
  const qrCheck = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['web/src/v2/components/QrCode.tsx'] });
  assert.equal(qrCheck.web.clientFull, false);
  assert.ok(
    qrCheck.web.clientTests.includes('web/tests/client/v2-mfa-l20.test.cjs'),
    'QrCode.tsx must select v2-mfa-l20.test.cjs through MfaSection.tsx',
  );

  // Real core server module covered by its own test and downstream route test
  const coreCheck = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['core/server/benchmark-evidence.cjs'] });
  assert.equal(coreCheck.core.serverFull, false);
  assert.ok(coreCheck.core.serverTests.includes('core/server/benchmark-evidence.test.cjs'));
  assert.ok(coreCheck.core.serverTests.includes('core/server/routes/models.test.cjs'));

  // Real Rust crate covered by direct dependent binary
  const rsCheck = selectAffectedTests({ repoRoot: REPO_ROOT, files: ['rs/crates/gguf/src/lib.rs'] });
  assert.equal(rsCheck.rust.workspaceFull, false);
  assert.ok(rsCheck.rust.packages.includes('gguf'));
  assert.ok(rsCheck.rust.packages.includes('gguf-meta'));
});

test('CLI outputs valid JSON with --json and human summary without it', () => {
  const jsonOut = execFileSync(process.execPath, [
    SELECT_CLI,
    '--files', 'rs/crates/diary-score-gap/src/lib.rs',
    '--json',
  ], { encoding: 'utf8' });
  const parsed = JSON.parse(jsonOut);
  assert.equal(parsed.fullRun, false);
  assert.ok(parsed.rust.packages.includes('diary-score-gap'));

  const humanOut = execFileSync(process.execPath, [
    SELECT_CLI,
    '--files', 'package.json',
  ], { encoding: 'utf8' });
  assert.match(humanOut, /FULL RUN/);
  assert.match(humanOut, /shared_config/);
});

test('CLI supports --base/--head using git diff --name-only', () => {
  const dir = makeTempFixture({
    'rs/crates/leaf/Cargo.toml': '[package]\nname = "leaf"\nversion = "0.1.0"\n',
    'rs/crates/leaf/src/lib.rs': 'pub fn a() -> i32 { 1 }\n',
  });
  try {
    execFileSync('git', ['init', '-b', 'main'], { cwd: dir, stdio: 'ignore' });
    execFileSync('git', ['config', 'user.email', 'test@example.invalid'], { cwd: dir });
    execFileSync('git', ['config', 'user.name', 'Test'], { cwd: dir });
    execFileSync('git', ['add', '.'], { cwd: dir });
    execFileSync('git', ['commit', '-m', 'init'], { cwd: dir, stdio: 'ignore' });
    const base = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: dir, encoding: 'utf8' }).trim();
    fs.writeFileSync(path.join(dir, 'rs/crates/leaf/src/lib.rs'), 'pub fn a() -> i32 { 2 }\n');
    execFileSync('git', ['add', '.'], { cwd: dir });
    execFileSync('git', ['commit', '-m', 'change leaf'], { cwd: dir, stdio: 'ignore' });

    const out = execFileSync(process.execPath, [
      SELECT_CLI,
      '--repo', dir,
      '--base', base,
      '--head', 'HEAD',
      '--json',
    ], { encoding: 'utf8' });
    const parsed = JSON.parse(out);
    assert.equal(parsed.fullRun, false);
    assert.deepEqual(parsed.changedFiles, ['rs/crates/leaf/src/lib.rs']);
    assert.deepEqual(parsed.rust.packages, ['leaf']);
  } finally {
    cleanup(dir);
  }
});

test('camelCase auth/sign-in, oauth, webauthn, and passkey paths force fullRun while authority stays clear', () => {
  for (const f of [
    'web/src/v2/surfaces/CliSignInTerminal.tsx',
    'core/server/chatgpt-oauth.cjs',
    'rs/bins/noevia-server/src/chatgpt_oauth_routes.rs',
    'rs/crates/passkey/tests/fixtures/simplewebauthn-v14.json',
    'web/qa/run.cjs',
  ]) {
    const r = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: [f] });
    assert.equal(r.fullRun, true, `expected fullRun for ${f}`);
  }
  assert.equal(selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: ['web/src/v2/authority-label.ts'] }).fullRun, false);
});

test('fail-safe escalates unhandled nested/JSON/CSS/unmatched files instead of returning empty commands', () => {
  for (const f of [
    'core/server/feature-catalog.json',
    'core/tests/server/oracles/example.json',
    'core/server/dav-settings.cjs',
  ]) {
    const r = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: [f] });
    assert.equal(r.core.serverFull, true, `expected serverFull for ${f}`);
    assert.ok(r.commands.length > 0, `expected non-empty commands for ${f}`);
  }
  for (const f of [
    'web/qa/cu/cu.cjs',
    'web/tests/client/fakes/xterm.js',
    'web/src/v2/surfaces/code.css',
  ]) {
    const r = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: [f] });
    assert.ok(r.commands.length > 0, `expected non-empty commands for ${f}`);
  }
});

test('skip.txt non-room QA helpers (v2-stub-server) are never emitted as runnable pageRooms', () => {
  const r = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: ['web/qa/mail-stub.cjs'] });
  assert.ok(!r.web.pageRooms.includes('v2-stub-server'), `v2-stub-server must not be in pageRooms: ${r.web.pageRooms}`);
  assert.ok(r.web.pageRooms.includes('v2-code-tab'), 'expected base page rooms fallback');
});

test('CLI rejects missing option values with exit code 2', () => {
  assert.throws(() => execFileSync(process.execPath, [SELECT_CLI, '--base'], { stdio: 'pipe' }), (err) => err.status === 2);
});

test('generated QA commands use node qa/run.cjs (full suite on fullRun, targeted rooms otherwise)', () => {
  const full = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'release', files: ['web/src/v2/components/QrCode.tsx'] });
  assert.equal(full.fullRun, true);
  assert.ok(full.commands.includes('cd web && npm run build && node qa/run.cjs'), `expected full qa/run.cjs in ${JSON.stringify(full.commands)}`);

  const targeted = selectAffectedTests({ repoRoot: REPO_ROOT, mode: 'working', files: ['web/qa/v2-code-tab.cjs'] });
  assert.equal(targeted.fullRun, false);
  assert.ok(targeted.commands.includes('cd web && npm run build && node qa/run.cjs v2-code-tab'), `expected targeted qa/run.cjs in ${JSON.stringify(targeted.commands)}`);
});

test('multi-file diff still escalates when an unmatched source file is paired with a matched one', () => {
  const corePair = selectAffectedTests({
    repoRoot: REPO_ROOT,
    mode: 'working',
    files: ['core/server/chat-export.cjs', 'core/server/dav-settings.cjs'],
  });
  assert.equal(corePair.core.serverFull, true, 'unmatched core source must escalate even alongside a matched module');

  const dir = makeTempFixture({
    'web/src/v2/surfaces/matched.ts': 'export const ok = 1;\n',
    'web/src/v2/surfaces/orphan-style.css': '.x { color: red; }\n',
    'web/src/v2/surfaces/orphan.tsx': "import './orphan-style.css';\nimport { ok } from './matched';\nexport const X = () => ok;\n",
    'web/tests/client/matched.test.cjs': "const ref = 'src/v2/surfaces/matched.ts';\n",
  });
  try {
    // orphan-style.css side-effect import must be traced to orphan.tsx even when followed by a `from '...'` import,
    // and because orphan.tsx has no test, pairing orphan-style.css with matched.ts must escalate to clientFull.
    const webPair = selectAffectedTests({
      repoRoot: dir,
      mode: 'working',
      files: ['web/src/v2/surfaces/matched.ts', 'web/src/v2/surfaces/orphan-style.css'],
    });
    assert.equal(webPair.web.clientFull, true, 'unmatched web source must escalate even alongside a matched file');

    // Now add a test referencing orphan.tsx and verify side-effect CSS import traces directly to that test!
    fs.writeFileSync(path.join(dir, 'web/tests/client/orphan.test.cjs'), "const ref = 'src/v2/surfaces/orphan.tsx';\n");
    const cssTrace = selectAffectedTests({
      repoRoot: dir,
      mode: 'working',
      files: ['web/src/v2/surfaces/orphan-style.css'],
    });
    assert.equal(cssTrace.web.clientFull, false);
    assert.deepEqual(cssTrace.web.clientTests, ['web/tests/client/orphan.test.cjs']);
  } finally {
    cleanup(dir);
  }
});
