const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

function walk(dir, out = []) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) walk(full, out);
    else if (/\.(ts|tsx|js|jsx)$/.test(ent.name)) out.push(full);
  }
  return out;
}

test('no file under web/src (excluding shared/api.ts) calls raw fetch() with POST/PUT/PATCH/DELETE', () => {
  const srcRoot = path.resolve(__dirname, '../../src');
  const violations = [];
  const re = /(?<![A-Za-z0-9_$.])fetch\s*\([^)]*\{[^}]*method\s*:\s*['"`](POST|PUT|PATCH|DELETE)['"`]/gs;
  for (const file of walk(srcRoot)) {
    const rel = path.relative(srcRoot, file).replace(/\\/g, '/');
    if (rel === 'shared/api.ts') continue;
    const text = fs.readFileSync(file, 'utf8');
    for (const m of text.matchAll(re)) {
      const line = text.slice(0, m.index).split('\n').length;
      violations.push(`${rel}:${line} (method: ${m[1]})`);
    }
  }
  assert.deepEqual(
    violations,
    [],
    `Mutating requests must use apiFetch (CSRF + auth handling), not raw fetch():\n${violations.join('\n')}`,
  );
});
