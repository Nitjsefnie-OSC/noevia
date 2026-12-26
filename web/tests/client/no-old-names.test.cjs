'use strict';
// Owner order 2026-12-01: no trace of the old "Cowork" brand and no named decision models (Laya, Kev) in the web client.
// The decision model is "System one": whatever model the server assigns to that role, never a name the client knows.
// The Coworkers feature is called Assistants (owner order 2026-12-01, Overseer's word): "coworker" in any case is forbidden too, in
// src/, public/, scripts/, qa/, docs/ and tests/, outside src/shared/legacy-assistant-names.ts (old addresses that are redirected).
//
// The only exceptions are names the server or a browser still uses on the wire or on disk. They live in
// src/shared/legacy-wire-names.ts (and the matching fallback in public/layout-mode.js), plus a short list of
// saved-chat field names and a server reason code that the server must rename together with the client.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..', '..');
const OLD_BRAND = /cowork(?!er)/gi; // "cowork", "Cowork", "COWORK", but not "coworker"/"Coworkers"
const OLD_MODELS = /(?<![a-z])(laya|kev|qwen[0-9.a-z-]*|gemma[0-9.a-z-]*|mistral|inkling|lfm2|deepseek[a-z-]*|llama-[0-9]+)(?![a-z])/gi;
const OLD_FEATURE = /coworker/gi; // "Coworkers", "coworker", "COWORKER_NAME_MAX", "sidebar.coworkers"

// Files where the legacy names are allowed: the one place the client keeps them.
const LEGACY_FILES = new Set(['src/shared/legacy-wire-names.ts', 'src/shared/legacy-assistant-names.ts']);
const THIS_FILE = 'tests/client/no-old-names.test.cjs';
// Identifiers the server sends or stores (saved chat history fields, a toolbox reason code). Renamed with the server.
const WIRE_TOKENS = ['coworkTask', 'coworkRepository', 'codeNeedsCowork'];
// Exactly the legacy strings the public layout script may still read (and then remove).
const PUBLIC_ALLOWED = { 'public/layout-mode.js': ["'cowork-layout-mode'"] };

// tests/ holds this repo's own tests only; the build host CI workspace (qa/ci-buildhost.sh, ci.yml) overlays noevia-core's
// tests/server/ next to them, which is that repo's code and not this guard's to judge.
const ownTests = () => walk('tests').filter((f) => !f.startsWith('tests/server/'));

function walk(dir) {
  const out = [];
  for (const entry of fs.readdirSync(path.join(ROOT, dir), { withFileTypes: true })) {
    const rel = `${dir}/${entry.name}`;
    if (entry.isDirectory()) out.push(...walk(rel));
    else if (/\.(ts|tsx|js|cjs|mjs|css|html|json|md)$/.test(entry.name)) out.push(rel);
  }
  return out;
}

function offenders(files, allowFor = () => [], patterns = [OLD_BRAND, OLD_MODELS, OLD_FEATURE]) {
  const found = [];
  for (const rel of files) {
    if (LEGACY_FILES.has(rel) || rel === THIS_FILE) continue;
    let text = fs.readFileSync(path.join(ROOT, rel), 'utf8');
    for (const token of [...WIRE_TOKENS, ...allowFor(rel)]) text = text.split(token).join('');
    text.split('\n').forEach((line, i) => {
      for (const re of patterns) {
        re.lastIndex = 0;
        const m = re.exec(line);
        if (m) found.push(`${rel}:${i + 1}: "${m[0]}" in ${line.trim().slice(0, 140)}`);
      }
    });
  }
  return found;
}

test('src/ names no old brand and no named decision model outside the legacy wire-name list', () => {
  const files = walk('src');
  assert.ok(files.length > 100, 'the walk found the source tree');
  assert.deepEqual(offenders(files), []);
});

test('public/ and the build scripts name no old brand or named model, except the layout key being migrated', () => {
  const files = [...walk('public'), ...walk('scripts'), 'package.json', 'ui-v2.html'];
  assert.deepEqual(offenders(files, (rel) => PUBLIC_ALLOWED[rel] || []), []);
});

test('the legacy wire-name list holds only what still has to work during the server rename', () => {
  const legacy = fs.readFileSync(path.join(ROOT, 'src/shared/legacy-wire-names.ts'), 'utf8');
  const values = [...legacy.matchAll(/export const (\w+)(?::[^=]+)? = ([^;]+);/g)].map(([, name, value]) => [name, value.trim()]);
  assert.deepEqual(Object.fromEntries(values), {
    LEGACY_CSRF_COOKIE: "'cowork_csrf'",
    CSRF_COOKIE: "'__Host-noevia_csrf'",
    LEGACY_LAYOUT_KEY: "'cowork-layout-mode'",
    LEGACY_TAB_ACCOUNT_KEYS: "['cowork-nextcloud-flow', 'cowork-new-account']",
    WIRE_CODE_TASK_MODE: "'cowork' as const",
    LEGACY_CODE_TASK_SENDER: "'Cowork'",
    DEFAULT_DIARY_FOLDER: "'Cowork/Diary'",
    STORAGE_RETRY_HEADER: "'X-Cowork-Storage-Retry'",
  }, 'a new legacy name needs a matching server-rename entry in the inventory');
});

test('the Assistants feature\'s old name appears nowhere in the client, its QA stub, docs or tests, outside the legacy address list', () => {
  const files = [...walk('src'), ...walk('public'), ...walk('scripts'), ...walk('qa'), ...walk('docs'), ...ownTests(), 'package.json', 'ui-v2.html'];
  assert.ok(files.some((f) => f.startsWith('tests/')) && files.some((f) => f.startsWith('docs/')), 'the walk found tests and docs');
  assert.deepEqual(offenders(files, () => [], [OLD_FEATURE]), []);
});

test('the legacy Assistants list holds only the old address segment and search word', () => {
  const legacy = fs.readFileSync(path.join(ROOT, 'src/shared/legacy-assistant-names.ts'), 'utf8');
  const values = [...legacy.matchAll(/export const (\w+)(?::[^=]+)? = ([^;]+);/g)].map(([, name, value]) => [name, value.trim()]);
  assert.deepEqual(Object.fromEntries(values), {
    LEGACY_ASSISTANTS_ROUTE: "'coworkers'",
    LEGACY_ASSISTANTS_SEARCH_WORD: "'coworkers'",
  }, 'a new legacy name needs a matching entry in the inventory');
});

test('the guard itself catches the old names, the old feature name in any case, and leaves look-alikes alone', () => {
  const hit = (s, res = [OLD_BRAND, OLD_MODELS]) => res.some((re) => { re.lastIndex = 0; return re.test(s); });
  for (const bad of ['Cowork task', "mode: 'cowork'", 'COWORK_VERSION', 'cowork-web', 'Decisions (Laya/Kev)', 'laya_router', 'kev-1b', 'qwen3-8b', 'Gemma', 'deepseek-legacy']) assert.equal(hit(bad), true, bad);
  for (const fine of ['Coworkers', 'coworker', 'System one', 'kevlar', 'playa', 'displayable', 'balayage', 'llama-bench']) assert.equal(hit(fine), false, fine);
  for (const bad of ['Coworkers', 'coworker', 'sidebar.coworkers', 'COWORKER_NAME_MAX', 'CoworkerForm', '#/coworkers/x']) assert.equal(hit(bad, [OLD_FEATURE]), true, bad);
  for (const fine of ['Assistants', 'assistant', 'cowork', 'co-worker']) assert.equal(hit(fine, [OLD_FEATURE]), false, fine);
});
