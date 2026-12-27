'use strict';
// code-tasks.cjs: what this process still reads of Code tasks once the Rust front runs them all. QA data only.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { execFileSync } = require('node:child_process');
const { createCodeTasks, parseRepos, view } = require('./code-tasks.cjs');
const { createJobs } = require('./jobs.cjs');

const temp = () => fs.mkdtempSync(path.join(os.tmpdir(), 'qa-code-tasks-'));
const gitRepo = (dir) => { fs.mkdirSync(dir, { recursive: true }); execFileSync('git', ['init', '--quiet', dir], { stdio: 'ignore', env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_SYSTEM: '/dev/null' } }); return dir; };

test('CODE_REPOS: absolute git checkouts only, first name wins, nothing else is ever offered', () => {
  const root = temp();
  const a = gitRepo(path.join(root, 'qa-a')), b = gitRepo(path.join(root, 'qa-b'));
  fs.mkdirSync(path.join(root, 'plain'));
  const repos = parseRepos(` qa-a|${a} ,qa-b|${b},qa-a|${b},rel|qa-b,plain|${path.join(root, 'plain')},gone|${path.join(root, 'gone')},|${a},bare`);
  assert.deepEqual(repos, [{ id: 'qa-a', path: fs.realpathSync(a) }, { id: 'qa-b', path: fs.realpathSync(b) }]);
  assert.deepEqual(createCodeTasks({ repos: `qa-a|${a}` }).repositories(), [{ id: 'qa-a' }], 'ids only, never a host path');
  assert.deepEqual(createCodeTasks({ repos: '' }).repositories(), []);
});

test('a project\'s tasks are read from the front\'s journals, never recovered: a running task stays running', () => {
  const dir = temp();
  const writer = createJobs({ dir, kinds: ['code'] });
  const mine = writer.create({ kind: 'code', projectId: 'qa-project', capabilities: ['read'] });
  writer.append(mine, 'job.started');
  writer.create({ kind: 'code', projectId: 'qa-other' });
  const before = fs.readFileSync(path.join(dir, 'jobs', `${mine}.jsonl`), 'utf8');
  const tasks = createCodeTasks({ repos: '' });
  const listed = tasks.list({ dir }, { id: 'qa-project' });
  assert.equal(listed.length, 1);
  assert.equal(listed[0].id, mine);
  assert.equal(listed[0].status, 'running', 'not marked interrupted');
  assert.equal(listed[0].approval, null, 'approval cards are the front\'s');
  assert.deepEqual(listed[0].capabilities, ['read']);
  assert.equal(fs.readFileSync(path.join(dir, 'jobs', `${mine}.jsonl`), 'utf8'), before, 'the journal is not written');
  assert.deepEqual(tasks.list({ dir }, { id: 'qa-none' }), []);
});

test('the view carries no token or host path beyond the task\'s own fields', () => {
  assert.equal(view(null), null);
  const v = view({ id: 'qa', status: 'completed', checkpoint: { task: 'QA task', branch: 'noevia/task-qa', token: 'qa-secret', worktree: '/srv/qa' },
    artifacts: [{ kind: 'native-network-report', network: { allowed: 1 } }, { kind: 'other' }] });
  assert.equal(v.task, 'QA task');
  assert.deepEqual(v.network, [{ allowed: 1 }]);
  assert.ok(!JSON.stringify(v).includes('qa-secret') && !JSON.stringify(v).includes('/srv/qa'));
  assert.ok(!('review' in v) && !('lifecycle' in v) && !('pipeline' in v));
});

test('noevia#4701: a failed task\'s raw error text never reaches the model of a project\'s chat', () => {
  const { forChat } = require('./shared-context.cjs');
  const dir = temp();
  const writer = createJobs({ dir, kinds: ['code'] });
  const failed = (error) => {
    const id = writer.create({ kind: 'code', projectId: 'qa-project' });
    writer.append(id, 'job.started');
    writer.append(id, 'checkpoint.created', { task: 'QA task', branch: 'noevia/task-qa' });
    writer.append(id, 'job.failed', { error });
  };
  for (const raw of ['Broken pipe (os error 32)', 'connect ECONNREFUSED 192.0.2.1:8080', 'git could not read that repository: fatal: bad object at /made/up/place',
    'The relay at 192.0.2.1:8080 did not answer.', 'Could not open /made/up/place for the task.']) failed(raw);
  const list = createCodeTasks({ repos: '' }).list({ dir }, { id: 'qa-project' });
  const said = forChat({ id: 'qa-project', sharedContext: { chat: true } }, list);
  assert.equal(said.split('Something went wrong on the server, so the task stopped.').length - 1, 5, said);
  assert.doesNotMatch(said, /os error|ECONN|192\.0\.2\.1|made\/up|fatal/);
  // Our own sentences still say what happened, and a task that did not fail says nothing.
  assert.equal(view({ id: 'qa', error: 'The model did not answer, so the task stopped. Try again in a moment.' }).error, 'The model did not answer, so the task stopped. Try again in a moment.');
  assert.equal(view({ id: 'qa', error: null }).error, null);
});
