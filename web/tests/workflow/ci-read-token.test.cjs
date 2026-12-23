'use strict';
// sbstndalton/noevia#3049 and noevia-web#263: no actions/checkout step may leave a credential in the checkout's
// .git/config (actions/checkout's default persist-credentials: true), where npm install, build and test steps (and
// any dependency lifecycle script) could read it. That covers the cross-repository checkouts given the shared read
// token and this repository's own checkouts (which would keep GITHUB_TOKEN). No later step fetches or pushes.
// The workflows are read with a YAML parser, not line patterns, so flow maps, quoted keys, inline steps and
// repeated keys cannot slip past the check (the class of bypass found in the noevia-rs#821 review).
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const YAML = require('yaml');

// The repo's own workflows, the only ones GitHub runs. web/.github is a leftover of the old split repo; reading that kept this green for nothing.
const dir = path.resolve(__dirname, '../../../.github/workflows');

/** A workflow's checkout steps and the problems with them (empty when every checkout is safe). */
function checkoutReport(text, name = 'workflow') {
  const doc = YAML.parseDocument(text, { uniqueKeys: true, merge: false });
  if (doc.errors.length) return { count: 0, problems: [`${name}: not readable YAML (${doc.errors[0].code})`] };
  const wf = doc.toJS({ maxAliasCount: 0 });
  if (!wf || typeof wf !== 'object' || !wf.jobs || typeof wf.jobs !== 'object') return { count: 0, problems: [`${name}: no jobs`] };
  const problems = [];
  let count = 0;
  for (const [job, def] of Object.entries(wf.jobs)) {
    for (const [i, step] of (Array.isArray(def?.steps) ? def.steps : []).entries()) {
      if (typeof step?.uses !== 'string' || !/^actions\/checkout@/i.test(step.uses.trim())) continue;
      count++;
      const persist = step.with?.['persist-credentials'];
      if (persist !== false && persist !== 'false') {
        problems.push(`${name}: jobs.${job}.steps[${i}] (${step.with?.path ?? step.with?.repository ?? 'checkout'}) keeps its credential in .git/config`);
      }
    }
  }
  return { count, problems };
}
const checkoutProblems = (text, name) => checkoutReport(text, name).problems;

test('every checkout in the workflows sets persist-credentials: false', () => {
  const files = fs.readdirSync(dir).filter((f) => /\.ya?ml$/.test(f));
  assert.ok(files.includes('ci.yml'), 'the workflows are read');
  let checkouts = 0;
  for (const file of files) {
    const report = checkoutReport(fs.readFileSync(path.join(dir, file), 'utf8'), file);
    checkouts += report.count;
    assert.deepEqual(report.problems, []);
  }
  assert.ok(checkouts >= 4, 'the checkouts are found');
});

const wrap = (steps) => `on: push\njobs:\n  t:\n    runs-on: ubuntu-latest\n    steps:\n${steps}`;

test('a safe checkout passes', () => {
  assert.deepEqual(checkoutProblems(wrap('      - uses: actions/checkout@v4\n        with:\n          token: x\n          persist-credentials: false\n')), []);
});

test('shapes a line pattern misses are still refused', () => {
  const cases = {
    'own checkout without the setting': '      - uses: actions/checkout@v4\n        with:\n          path: self\n',
    'flow map with': '      - uses: actions/checkout@v4\n        with: {token: x, path: ws}\n',
    'quoted keys': '      - "uses": "actions/checkout@v4"\n        "with":\n          "token": x\n',
    'inline step': '      - {uses: actions/checkout@v4, with: {token: x, persist-credentials: true}}\n',
    'setting in a comment only': '      - uses: actions/checkout@v4\n        with:\n          token: x # persist-credentials: false\n',
    'setting true': '      - uses: actions/checkout@v4\n        with:\n          persist-credentials: true\n',
  };
  for (const [label, steps] of Object.entries(cases)) {
    assert.equal(checkoutProblems(wrap(steps)).length, 1, label);
  }
});

test('a repeated key or an unreadable file is refused, not read leniently', () => {
  const dup = '      - uses: actions/checkout@v4\n        with:\n          persist-credentials: false\n          persist-credentials: true\n';
  assert.match(checkoutProblems(wrap(dup))[0], /not readable YAML/);
  assert.match(checkoutProblems('jobs: [unclosed')[0], /not readable YAML/);
  const merged = '      - uses: actions/checkout@v4\n        with:\n          <<: {persist-credentials: false}\n          token: x\n';
  assert.equal(checkoutProblems(wrap(merged)).length, 1, 'a merge key does not count as the setting');
});
