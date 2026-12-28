'use strict';
// The release image runs these client tests with only web/ and core/ laid out under /app. A test that reads another part of the repo passes here and
// fails there, half an hour into a release build (#4546). So: every path in tests/client that climbs out of web/ needs a COPY of exactly that file, or of
// a folder above it, to the same place in the test stage of build/web.Dockerfile. CI's test shards run the same files in that layout too and get such a
// file only by a mount, so each of those copies needs one there, at the same place. Skipped inside the image and CI's copy of it, which hold no repo; CI
// runs it in the checkout (job "changes"). In a checkout a moved Dockerfile or shard step fails here instead of switching the check off.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const DOCKERFILE = path.join(__dirname, '../../../build/web.Dockerfile');
const WORKFLOW = path.join(__dirname, '../../../.github/workflows/ci.yml');
const ASSEMBLER = path.join(__dirname, '../../../deploy/tools/assemble-release.sh');
const CI = path.join(__dirname, '../../../.github/workflows/ci.yml');
const CHECKOUT = fs.existsSync(path.join(__dirname, '../../../release/versions.lock'));
/** Read only if it is there, so the image does not need it: file name, path, why. */
const OPTIONAL = [['search-limits-2399.test.cjs', 'noevia-core/server/routes/chat-lists.cjs', 'an old checkout beside this one; compared only if it exists']];

/** Repo paths a source text reaches above web/ (three or more steps up from tests/client), written as one string or as '..' arguments. '' is the root itself. */
function climbs(source) {
  const found = [];
  for (const m of source.matchAll(/(['"`])((?:\.\.\/){2,}\.\.(?:\/[^'"`]*)?)\1/g)) found.push(m[2]);
  for (const m of source.matchAll(/((?:(['"])\.\.\2\s*,\s*){2,}(['"])\.\.\3)((?:\s*,\s*(['"])[^'"]*\5)*)/g)) found.push(`${m[1]}${m[4]}`.replace(/['"\s]/g, '').split(',').join('/'));
  // One step above web/ by a helper that starts there: `const ROOT = path.join(__dirname, '..', '..')`, then read('../X') or path.join(ROOT, '..', 'X') (#4633).
  if (/=\s*path\.(?:join|resolve)\(__dirname,\s*(?:(['"])\.\.\1\s*,\s*(['"])\.\.\2|(['"])\.\.\/\.\.\/?\3)\s*\)/.test(source)) {
    for (const m of source.matchAll(/\b(?!require\b)\w+\(\s*(?:[A-Z_]+\s*,\s*)?(['"`])\.\.\/(?!\.\.)([^'"`]+)\1/g)) found.push(`../../../${m[2]}`);
    for (const m of source.matchAll(/\(\s*[A-Z_]+\s*,\s*(['"])\.\.\1((?:\s*,\s*(['"])[^'"]+\3)+)/g)) found.push(`../../../${m[2].replace(/['"\s]/g, '').split(',').filter(Boolean).join('/')}`);
  }
  return found.map((p) => path.posix.normalize(path.posix.join('web/tests/client', p))).map((p) => (p === '.' ? '' : p)).filter((p) => !/^(web|core)(\/|$)/.test(p));
}

/** What the test stage ("AS build") gets at the same place as in the repo, seen from /app/tests/client: `COPY x /x`, or `COPY noevia/x /x` for the root's own files. */
function copied(dockerfile) {
  const stage = dockerfile.split(/^FROM /m).find((s) => /^\S+ AS build\b/.test(s));
  assert.ok(stage, 'no build stage in web.Dockerfile');
  return [...stage.matchAll(/^COPY (?!--from)(\S+) (\S+)$/gm)].map(([, from, to]) => [from.replace(/^noevia\//, ''), to]).filter(([from, to]) => to === `/${from}`).map(([from]) => from.replace(/\/$/, ''));
}
const missing = (paths, copies) => paths.filter((p) => !copies.some((c) => p === c || p.startsWith(`${c}/`)));

/** What CI's test shards get at the same place as in the repo: `-v "$PWD/x:/x:ro"` in the step that asks web-qualification.sh for its shard. */
function mounted(workflow) {
  const step = workflow.replace(/^\s*#.*$/gm, '').split(/^ {6}- /m).find((s) => /\bweb-qualification\.sh shard /.test(s));
  assert.ok(step, 'no step in ci.yml calls "web-qualification.sh shard"');
  return [...step.matchAll(/ -v "\$PWD\/([^":]+):\/([^":]+)(?::ro)?"/g)].filter(([, from, to]) => from === to).map(([, from]) => from);
}

/** The root's own files the recipe copies (`COPY noevia/x …`, any stage) that the packed release's .dockerignore still shuts out: it ignores noevia/ but for `!noevia/x`. */
const shutOut = (dockerfile, assembler) => [...dockerfile.matchAll(/^COPY (noevia\/\S+) /gm)].map(([, from]) => from).filter((from) => !assembler.includes(`\\n!${from}\\n`));

/** The root's own files the recipe copies that the path filter `assembly` of ci.yml does not list, by name or by a folder above them: a change to one alone would skip the jobs that build the image and run its tests (#4728). */
function unwatched(dockerfile, ci) {
  const block = /^( +)assembly:\n((?:\1 +\S.*\n)+)/m.exec(ci);
  assert.ok(block, 'no assembly filter in ci.yml');
  const listed = [...block[2].matchAll(/^ +- '([^']+)'/gm)].map(([, glob]) => glob);
  const files = [...dockerfile.matchAll(/^COPY noevia\/(\S+) /gm)].map(([, file]) => file);
  return files.filter((file) => !listed.some((glob) => file === glob || (glob.endsWith('/**') && file.startsWith(glob.slice(0, -2)))));
}

test('the check finds what it is for', () => {
  assert.deepEqual(climbs(`require('../../../rs/a.json'); path.join(__dirname, '..', '..', '..', 'docs', 'b.md'); path.resolve(__dirname, "../../..")`), ['rs/a.json', '', 'docs/b.md']);
  assert.deepEqual(climbs(`require('../../src/x.ts'); require('../../../core/server/y.cjs'); path.join(__dirname, '..', '..', 'src')`), []);
  const root = `const ROOT = path.join(__dirname, '..', '..'); const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');`;
  assert.deepEqual(climbs(`${root} read('../NOTICES.md'); read('src/a.css'); path.join(ROOT, '..', 'docs/c.md'); path.join(ROOT, '..', 'rs', 'crates', 'd.rs'); read('../core/x.cjs')`), ['NOTICES.md', 'docs/c.md', 'rs/crates/d.rs']);
  assert.deepEqual(climbs(`read('../fixtures/a.json'); require('../stub.cjs')`), [], 'without such a root one step up stays inside web/');
  assert.deepEqual(copied('FROM node AS build\nCOPY noevia/NOTICES.md /NOTICES.md\nCOPY noevia/b.md /c.md\n'), ['NOTICES.md']);
  assert.deepEqual(shutOut('COPY noevia/a.md /a.md\nCOPY noevia/b.sh /app/b.sh\nCOPY --from=x /y /z\n', "printf 'noevia\\n!noevia/a.md\\nservices\\n'"), ['noevia/b.sh']);
  const filters = "filters: |\n    deploy:\n      - 'b.md'\n    assembly:\n      - 'build/**'\n      # why\n      - 'a.md'\n    split:\n      - 'c.md'\n";
  assert.deepEqual(unwatched('COPY noevia/a.md /a.md\nCOPY noevia/b.md /b.md\nCOPY noevia/build/x.sh /x.sh\nCOPY noevia/builder /y\nCOPY noevia/c.md /c.md\nCOPY web/ ./\n', filters), ['b.md', 'builder', 'c.md']);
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

test("every file the image's test stage copies from outside web/ and core/ is in CI's test shards too", { skip: !CHECKOUT && 'inside the image' }, () => {
  const lacking = missing(copied(fs.readFileSync(DOCKERFILE, 'utf8')), mounted(fs.readFileSync(WORKFLOW, 'utf8')));
  assert.deepEqual(lacking, [], 'add -v "$PWD/<path>:/<path>:ro" to the docker run of the step in .github/workflows/ci.yml that calls "web-qualification.sh shard"');
});

test("the root's own files the recipe copies get past the release's .dockerignore", { skip: !CHECKOUT && 'inside the image' }, () => {
  assert.deepEqual(shutOut(fs.readFileSync(DOCKERFILE, 'utf8'), fs.readFileSync(ASSEMBLER, 'utf8')), [], 'add "!<path>" to the .dockerignore line of deploy/tools/assemble-release.sh');
});

test("a change to one of the root's own files the recipe copies starts the CI jobs that build it", { skip: !CHECKOUT && 'inside the image' }, () => {
  assert.deepEqual(unwatched(fs.readFileSync(DOCKERFILE, 'utf8'), fs.readFileSync(CI, 'utf8')), [], 'add "- \'<path>\'" to the assembly filter of .github/workflows/ci.yml');
});
