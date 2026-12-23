'use strict';
// The release image runs these client tests with only web/ and core/ laid out under /app. A test that reads another part of the repo passes here and
// fails there, half an hour into a release build (#4546). So: every path in tests/client that climbs out of web/ needs a COPY of exactly that file, or of
// a folder above it, to the same place in the test stage of build/web.Dockerfile. Skipped inside the image and CI's copy of it, which hold no repo;
// CI runs it in the checkout (job "changes"). In a checkout a moved Dockerfile fails here instead of switching the check off.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const DOCKERFILE = path.join(__dirname, '../../../build/web.Dockerfile');
const CHECKOUT = fs.existsSync(path.join(__dirname, '../../../release/versions.lock'));
/** Read only if it is there, so the image does not need it: file name, path, why. */
const OPTIONAL = [['search-limits-2399.test.cjs', 'noevia-core/server/routes/chat-lists.cjs', 'an old checkout beside this one; compared only if it exists']];

/** Repo paths a source text reaches above web/ (three or more steps up from tests/client), written as one string or as '..' arguments. '' is the root itself. */
function climbs(source) {
  const found = [];
  for (const m of source.matchAll(/(['"`])((?:\.\.\/){2,}\.\.(?:\/[^'"`]*)?)\1/g)) found.push(m[2]);
  for (const m of source.matchAll(/((?:(['"])\.\.\2\s*,\s*){2,}(['"])\.\.\3)((?:\s*,\s*(['"])[^'"]*\5)*)/g)) found.push(`${m[1]}${m[4]}`.replace(/['"\s]/g, '').split(',').join('/'));
  return found.map((p) => path.posix.normalize(path.posix.join('web/tests/client', p))).map((p) => (p === '.' ? '' : p)).filter((p) => !/^(web|core)(\/|$)/.test(p));
}

/** What the test stage ("AS build") gets at the same place as in the repo, seen from /app/tests/client: `COPY x /x`. */
function copied(dockerfile) {
  const stage = dockerfile.split(/^FROM /m).find((s) => /^\S+ AS build\b/.test(s));
  assert.ok(stage, 'no build stage in web.Dockerfile');
  return [...stage.matchAll(/^COPY (?!--from)(\S+) (\S+)$/gm)].filter(([, from, to]) => to === `/${from}`).map(([, from]) => from.replace(/\/$/, ''));
}
const missing = (paths, copies) => paths.filter((p) => !copies.some((c) => p === c || p.startsWith(`${c}/`)));

test('the check finds what it is for', () => {
  assert.deepEqual(climbs(`require('../../../rs/a.json'); path.join(__dirname, '..', '..', '..', 'docs', 'b.md'); path.resolve(__dirname, "../../..")`), ['rs/a.json', '', 'docs/b.md']);
  assert.deepEqual(climbs(`require('../../src/x.ts'); require('../../../core/server/y.cjs'); path.join(__dirname, '..', '..', 'src')`), []);
  const docker = 'FROM a AS front\nCOPY docs /docs\nFROM node AS build\nCOPY web/ ./\nCOPY rs/one.json /rs/one.json\nCOPY rs/dir/ /rs/dir/\nCOPY rs/moved.json /x.json\nFROM b\nCOPY docs /docs\n';
  assert.deepEqual(copied(docker), ['rs/one.json', 'rs/dir']);
  assert.deepEqual(missing(['rs/one.json', 'rs/dir/deep.json', 'rs/dir2/x', 'rs/moved.json', 'docs/a', ''], copied(docker)), ['rs/dir2/x', 'rs/moved.json', 'docs/a', '']);
});

test('every file the client tests read outside web/ and core/ is in the image too', { skip: !CHECKOUT && 'inside the image' }, () => {
  const copies = copied(fs.readFileSync(DOCKERFILE, 'utf8'));
  const bad = [];
  for (const file of fs.readdirSync(__dirname, { recursive: true }).map(String).filter((f) => /\.(cjs|mjs|js)$/.test(f) && f !== path.basename(__filename))) {
    const paths = climbs(fs.readFileSync(path.join(__dirname, file), 'utf8')).filter((p) => !OPTIONAL.some(([f, o]) => f === file && o === p));
    for (const p of missing(paths, copies)) bad.push(`${file} reads ${p || 'the whole repo'}`);
  }
  assert.deepEqual(bad, [], 'add "COPY <path> /<path>" to the test stage of build/web.Dockerfile, or keep the test inside web/ and core/');
});
