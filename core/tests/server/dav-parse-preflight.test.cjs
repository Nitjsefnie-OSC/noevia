'use strict';

// tests/server/dav-parse-preflight.cjs: one loud line when the pinned dav-parse.wasm is missing or wrong.
const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const script = path.join(__dirname, 'dav-parse-preflight.cjs');
const bytes = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');
const REF = 'b'.repeat(40);

function run({ lock, wasm, required }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dav-preflight-'));
  try {
    const lockFile = path.join(dir, 'dav-parse.lock');
    const wasmFile = path.join(dir, 'dav-parse.wasm');
    fs.writeFileSync(lockFile, lock);
    if (wasm) fs.writeFileSync(wasmFile, wasm);
    const env = { PATH: process.env.PATH, DAV_PARSE_LOCK: lockFile, DAV_PARSE_WASM: wasmFile };
    if (required) env.DAV_PARSE_WASM_REQUIRED = '1';
    return spawnSync(process.execPath, [script], { env, encoding: 'utf8' });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
const lockFor = (b) => `# comment\nNOEVIA_RS_REF=${REF}\nDAV_PARSE_WASM_SHA256=${sha(b)}\n`;

test('the pinned module passes quietly, required or not', () => {
  for (const required of [true, false]) {
    const r = run({ lock: lockFor(bytes), wasm: bytes, required });
    assert.equal(r.status, 0);
    assert.equal(r.stderr, '');
  }
});

test('a missing module is one loud line that names the cause and the pinned ref; an error when required', () => {
  const r = run({ lock: lockFor(bytes), wasm: null, required: true });
  assert.equal(r.status, 1);
  assert.equal(r.stderr.trim().split('\n').length, 1);
  assert.match(r.stderr, /dav-parse\.wasm missing or not the pinned sha \(build from git archive \$NOEVIA_RS_REF\)/);
  assert.match(r.stderr, /dav-parse\.wasm missing \(/);
  assert.ok(r.stderr.includes(`git archive ${REF}`));
});

test('a module with another sha is refused with both digests', () => {
  const other = Buffer.concat([bytes, Buffer.from([0])]);
  const r = run({ lock: lockFor(bytes), wasm: other, required: true });
  assert.equal(r.status, 1);
  assert.match(r.stderr, /not the pinned sha \(.*is [0-9a-f]{64}, the lock pins [0-9a-f]{64}\)/);
  assert.ok(r.stderr.includes(sha(other)) && r.stderr.includes(sha(bytes)));
});

test('without DAV_PARSE_WASM_REQUIRED it warns and exits 0', () => {
  const r = run({ lock: lockFor(bytes), wasm: null, required: false });
  assert.equal(r.status, 0);
  assert.match(r.stderr, /WARNING: dav-parse\.wasm missing or not the pinned sha/);
  assert.match(r.stderr, /DAV_PARSE_WASM_REQUIRED is not 1/);
});

test('an unreadable or empty lock is reported, not thrown', () => {
  const r = run({ lock: '# nothing pinned\n', wasm: bytes, required: true });
  assert.equal(r.status, 1);
  assert.match(r.stderr, /has no DAV_PARSE_WASM_SHA256/);
  assert.ok(!/at .*\.cjs:\d+/.test(r.stderr), 'no stack trace');
});
