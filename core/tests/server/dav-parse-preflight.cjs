#!/usr/bin/env node
'use strict';

// Run before the server tests, from the app root (the laid-out /app, see deploy/tools/web-qualification.sh):
//   node tests/server/dav-parse-preflight.cjs && node --test ...
// The suite needs the exact dav-parse.wasm that server/dav-parse.lock pins. Without it (or with a
// module built from another noevia-rs commit) dozens of tests fail one by one with unrelated-looking
// messages. This prints one line that names the cause and how to fix it.
//   DAV_PARSE_WASM_REQUIRED=1 (CI, the image build): a missing or wrong module is an error, exit 1.
//   otherwise: a loud warning, exit 0 (the wasm-guarded tests skip; the rest will fail on their own).
// DAV_PARSE_WASM and DAV_PARSE_LOCK override the two paths (the loader reads DAV_PARSE_WASM too).

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..', '..');
const lockFile = process.env.DAV_PARSE_LOCK || path.join(root, 'server', 'dav-parse.lock');
const wasmFile = process.env.DAV_PARSE_WASM || path.join(root, 'server', 'wasm', 'dav-parse.wasm');
const required = process.env.DAV_PARSE_WASM_REQUIRED === '1';

function readLock() {
  const out = {};
  for (const line of fs.readFileSync(lockFile, 'utf8').split('\n')) {
    const m = /^([A-Z0-9_]+)=(\S+)\s*$/.exec(line);
    if (m) out[m[1]] = m[2];
  }
  return out;
}

function problem() {
  let lock;
  try { lock = readLock(); } catch { return `dav-parse.lock is unreadable (${lockFile})`; }
  const pinned = lock.DAV_PARSE_WASM_SHA256;
  if (!/^[0-9a-f]{64}$/.test(pinned || '')) return `dav-parse.lock has no DAV_PARSE_WASM_SHA256 (${lockFile})`;
  let bytes;
  try { bytes = fs.readFileSync(wasmFile); } catch { return `dav-parse.wasm missing (${wasmFile})`; }
  const actual = crypto.createHash('sha256').update(bytes).digest('hex');
  if (actual !== pinned) return `dav-parse.wasm not the pinned sha (${wasmFile} is ${actual}, the lock pins ${pinned})`;
  return null;
}

const bad = problem();
if (!bad) process.exit(0);
let ref = '$NOEVIA_RS_REF';
try { ref = readLock().NOEVIA_RS_REF || ref; } catch { /* the message above already says so */ }
const fix = `build from git archive ${ref} with tools/build-dav-parse-wasm.sh (as .github/workflows/ci.yml does), not from rs/ HEAD, and put it at server/wasm/dav-parse.wasm`;
const line = `dav-parse.wasm missing or not the pinned sha (build from git archive $NOEVIA_RS_REF): ${bad}; ${fix}`;
if (required) {
  console.error(`dav-parse preflight: ERROR: ${line}`);
  process.exit(1);
}
console.error(`dav-parse preflight: WARNING: ${line}. DAV_PARSE_WASM_REQUIRED is not 1, so wasm-guarded tests skip and the others will fail.`);
process.exit(0);
