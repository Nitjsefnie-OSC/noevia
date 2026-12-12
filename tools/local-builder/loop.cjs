'use strict';

const { createHash } = require('node:crypto');
const { buildPack } = require('./lib/pack.cjs');
const { denied, guardDiff } = require('./lib/guard.cjs');

const STEPS = 12, WALL_MS = 40 * 60_000, ROUND_MS = 20 * 60_000, REQUEST_MS = 420_000;
const POLL_MS = 30_000, IDLE_WAIT_MS = 10 * 60_000;
const retryable = error => [429, 502, 503, 504].includes(error.status) ||
  ['TRANSIENT', 'ECONNRESET', 'ECONNREFUSED', 'ETIMEDOUT', 'EPIPE'].includes(error.code);
const capped = () => Object.assign(Error('task time limit'), { code: 'LIMIT' });

const CLEANUP_MS = 2000;

function raceSignal(pending, signal) {
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise((resolve, reject) => {
    const abort = () => reject(signal.reason);
    signal.addEventListener('abort', abort, { once: true });
    pending.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort));
  });
}

function listsModel(reply, modelId, alias, allowExtra = false) {
  const ids = Array.isArray(reply?.data) ? reply.data.map(item => item?.id) : [];
  return ids.includes(modelId) && (allowExtra || ids.every(id => id === modelId || id === alias));
}

async function runBuilder(config, task, { gate, pi, runTest, clock, fs, stateFiles }) {
  const modelId = config.roles?.[config.role];
  const alias = config.modelAlias ?? 'home';
  const allowExtra = config.gateway === true;
  const maxCompletions = config.maxCompletions ?? 60;
  if (!Number.isSafeInteger(maxCompletions) || maxCompletions < 1) return 1;
  const maxEmptyStops = config.maxEmptyStops ?? 3;
  if (!Number.isSafeInteger(maxEmptyStops) || maxEmptyStops < 1) return 1;
  const minIdle = config.minIdleSeconds ?? 900;
  if (typeof modelId !== 'string' || !modelId || typeof alias !== 'string' || !alias || modelId === alias || !Number.isSafeInteger(minIdle) ||
      (minIdle !== 0 && minIdle < 900)) return 1;
  if (!Array.isArray(task.paths) || !Array.isArray(task.files) || typeof task.text !== 'string' ||
      !['test', 'pin', 'lint', 'docs-with-code', 'fix'].includes(task.kind)) return 1;
  const paths = [...task.paths, ...task.files.map(file => file.path)];
  if (denied(paths).length) return 4;
  if (!paths.length || task.files.length > 3 || !task.text?.trim()) return 1;

  const key = createHash('sha256').update(JSON.stringify([modelId, task])).digest('hex');
  const started = clock.now();
  let deadline = started + WALL_MS, state;
  const remaining = () => deadline - clock.now();
  async function invoke(action, max = REQUEST_MS, checkpoint = false) {
    const left = remaining();
    const timeoutMs = left > 0 ? Math.min(left, max, REQUEST_MS) : checkpoint ? CLEANUP_MS : 0;
    if (timeoutMs <= 0) throw capped();
    const signal = clock.timeout(timeoutMs);
    signal.throwIfAborted();
    const pending = Promise.resolve(action({ signal, deadline, timeoutMs }));
    try {
      const value = await raceSignal(pending, signal);
      if (!checkpoint && remaining() <= 0) throw capped();
      return value;
    } catch (error) {
      if (!signal.aborted) throw error;
      const cleanup = pending.then(() => true, () => true);
      const joined = await raceSignal(cleanup, clock.timeout(CLEANUP_MS)).catch(() => false);
      if (!joined) {
        const signal = clock.timeout(5000);
        const exit = Promise.resolve().then(() => pi.kill({ signal, deadline, timeoutMs: 5000 }));
        const stopped = await raceSignal(Promise.all([cleanup, exit]), signal).catch(() => false);
        if (!stopped) throw Object.assign(Error('adapter did not stop'), { code: 'UNJOINED' });
      }
      if (checkpoint || remaining() <= 0) throw capped();
      throw Object.assign(Error('operation timed out'), { code: 'TRANSIENT' });
    }
  }
  const read = name => invoke(options => fs.read(name, options));
  const write = (name, data) => invoke(options => fs.write(name, data, options));
  const checkpoint = (name, data) => invoke(options => stateFiles.write(name, data, options), CLEANUP_MS, true);
  const save = () => checkpoint('STATE.json', JSON.stringify(state) + '\n');
  const wait = ms => invoke(({ signal, ...limit }) => clock.wait(Math.min(ms, limit.timeoutMs),
    { signal, ...limit }));
  const diff = () => invoke(options => fs.diff(options));
  const pack = async () => (await buildPack({ ...task, task: task.text, failingTest: state.testTail ?? task.failingTest },
    { maxTokens: config.maxTokens, lstat: path => invoke(options => fs.lstat(path, options)) })).text;
  const diffDenied = ({ nameStatus, rawMode, lines }) => {
    if (typeof nameStatus !== 'string' || typeof rawMode !== 'string') return true;
    try {
      return guardDiff(nameStatus, rawMode).length ||
        (task.kind === 'fix' && (!Number.isSafeInteger(lines) || lines < 0 || lines >= 150));
    } catch {
      return true;
    }
  };

  let quietSince;
  async function idle() {
    let blockedSince = clock.now();
    for (;;) {
      let activity, ownerHeld = false, loaded = false;
      const maxPoll = blockedSince === undefined ? POLL_MS :
        Math.min(POLL_MS, Math.max(1, blockedSince + IDLE_WAIT_MS - clock.now()));
      try {
        activity = await invoke(options => gate.activity(options), maxPoll);
        ownerHeld = activity?.owner_hold === true || activity?.ownerHold === true ||
          activity?.queue?.ownerHold === true || activity?.queue?.owner_hold === true;
        if (!ownerHeld && minIdle && activity?.others_active === false && activity.seconds_since === null) {
          const listing = await invoke(options => gate.models(options), maxPoll);
          loaded = Array.isArray(listing?.data) && listing.data.some(entry =>
            entry.id === modelId && (allowExtra || entry.status?.value === 'loaded'));
        }
      } catch (error) {
        if (!retryable(error)) throw error;
        activity = undefined;
        ownerHeld = false;
      }
      const now = clock.now(), seconds = activity?.seconds_since;
      if (!ownerHeld && activity?.others_active === false && (minIdle === 0 || (Number.isFinite(seconds) && seconds >= minIdle))) {
        return true;
      }
      if (!ownerHeld && loaded) {
        quietSince ??= now;
        blockedSince = undefined;
        if (now - quietSince >= minIdle * 1000) return true;
      } else {
        quietSince = undefined;
        blockedSince ??= now;
        if (now - blockedSince >= IDLE_WAIT_MS) return false;
      }
      await wait(blockedSince === undefined ? POLL_MS : Math.min(POLL_MS, blockedSince + IDLE_WAIT_MS - now));
    }
  }

  try {
    const saved = await invoke(options => stateFiles.read('STATE.json', options));
    if (saved) {
      const prior = JSON.parse(saved);
      if (prior.key !== key || !Number.isFinite(prior.started) || prior.started > started) return 1;
      state = prior;
      deadline = Math.min(deadline, state.started + WALL_MS);
    } else state = { key, started, steps: 0, rounds: 0, roundMs: 0 };
    state.completions ??= 0;
    state.consecutiveEmptyStops ??= 0;
    state.emptyStopHint ??= '';
    if (state.finished !== undefined) return diffDenied(await diff()) ? 4 : state.finished;
    if (!listsModel(await invoke(options => gate.models(options)), modelId, alias, allowExtra)) return 1;
    await invoke(options => pi.configure({ modelId, baseUrl: config.baseUrl, contextWindow: config.contextWindow, ...options }));
    if (await read('PLAN.md') == null) await write('PLAN.md', task.text + '\n');
    if (await read('NOTES.md') == null) await write('NOTES.md', '');
    const handback = async (reason, changes) => {
      const plan = await read('PLAN.md'), context = await pack();
      await checkpoint('HANDBACK.md', [task.text, reason, '## Context\n' + context, '## Plan\n' + plan,
        '## Last test output\n' + (state.testTail ?? ''), '## Diff\n' + changes.text].join('\n\n') + '\n');
      state.finished = 3;
      return 3;
    };
    while (remaining() > 0) {
      const before = await diff();
      if (diffDenied(before)) return 4;
      if (state.completions >= maxCompletions) return await handback('Completion limit reached.', before);
      if (state.pendingTest) {
        const result = await invoke(runTest);
        if (result?.code === 75) {
          await wait(POLL_MS);
          continue;
        }
        if (!Number.isInteger(result?.code)) return 1;
        state.pendingTest = false;
        const changes = await diff();
        if (diffDenied(changes)) return 4;
        if (result.code === 0) {
          if (!changes.nameStatus.length) return 1;
          state.finished = 0;
          return 0;
        }
        state.testTail = String(result.output ?? '').slice(-8000);
        state.roundMs = 0;
        if (++state.rounds === 3) return await handback('Three edit rounds failed the targeted test.', changes);
        await save();
      }
      if (state.steps >= STEPS || state.roundMs >= ROUND_MS || !await idle()) return 2;
      const prompt = [await pack(), '## PLAN.md\n' + String(await read('PLAN.md') ?? '').slice(-2000),
        '## NOTES.md\n' + String(await read('NOTES.md') ?? '').slice(-2000),
        state.emptyStopHint,
        'Make one small T0 edit step. Record progress in PLAN.md and NOTES.md. The loop runs the targeted test.']
        .filter(Boolean).join('\n\n');
      const start = clock.now();
      let reserved = 0, completions = 0, tally, resumeLater = false, promptSignal;
      const reserveCorrection = async () => {
        if (state.steps >= STEPS || remaining() <= 0 || promptSignal?.aborted) return false;
        state.steps++;
        reserved++;
        await save();
        return true;
      };
      const reserveCompletion = async () => {
        if (state.completions >= maxCompletions || remaining() <= 0 || promptSignal?.aborted) return false;
        state.completions++;
        completions++;
        await save();
        return true;
      };
      try {
        state.steps++;
        await save();
        const result = await invoke(options => {
          promptSignal = options.signal;
          return pi.prompt(prompt, { ...options, reserveCorrection, reserveCompletion });
        }, ROUND_MS - state.roundMs);
        tally = result;
        state.consecutiveEmptyStops = 0;
        state.emptyStopHint = '';
        state.pendingTest = result.edited;
      } catch (error) {
        tally = error;
        if (!retryable(error)) throw error;
        if (diffDenied(await diff())) return 4;
        if (error.emptyStop === true) {
          state.consecutiveEmptyStops++;
          state.emptyStopHint = 'Recovery note (empty completion #' + state.consecutiveEmptyStops +
            '): the previous step ended empty without editing, likely after reading too much file context. ' +
            'Read bounded line ranges (offset/limit) around the target symbol instead of whole large files, and make one small edit directly.';
        }
        resumeLater = true;
      } finally {
        if (Number.isSafeInteger(tally?.retries)) state.steps += Math.max(0, tally.retries - reserved);
        if (Number.isSafeInteger(tally?.completions)) {
          state.completions = Math.min(maxCompletions, state.completions + Math.max(0, tally.completions - completions));
        }
        state.roundMs += Math.min(REQUEST_MS, clock.now() - start);
        await save();
      }
      if (state.consecutiveEmptyStops >= maxEmptyStops) {
        return await handback('Repeated empty completions without edits (empty_stop).', await diff());
      }
      if (resumeLater && state.steps < STEPS) await wait(POLL_MS);
    }
    return 2;
  } catch (error) {
    if (error.code === 'UNJOINED') { await save().catch(() => {}); state = undefined; return 5; }
    if (error.code === 'LIMIT' || retryable(error)) return 2;
    if (error.code === 'DENIED') return 4;
    if (error.status === 409) return 1;
    throw error;
  } finally {
    if (state) {
      try { await save(); } catch (error) {
        if (error.code === 'UNJOINED') return 5;
        throw error;
      }
    }
  }
}

async function main() {
  const { readFile, writeFile, rename } = require('node:fs/promises');
  const { isAbsolute, join, resolve } = require('node:path');
  const { setTimeout: wait } = require('node:timers/promises');
  const { parseArgs } = require('node:util');
  const { createGateClient } = require('./lib/clients.cjs');
  const { createPiClient } = require('./lib/pi-client.cjs');
  const { values } = parseArgs({ options: {
    config: { type: 'string' }, task: { type: 'string' }, driver: { type: 'string' },
    'min-idle-seconds': { type: 'string' },
  } });
  const config = JSON.parse(await readFile(values.config, 'utf8'));
  const task = JSON.parse(await readFile(values.task, 'utf8'));
  if (!config.stateDir || !isAbsolute(config.stateDir)) return 1;
  const stateFiles = {
    read: (name, { signal }) => readFile(join(config.stateDir, name), { encoding: 'utf8', signal }).catch(error => {
      if (error.code !== 'ENOENT') throw error;
    }),
    async write(name, data, { signal }) {
      const target = join(config.stateDir, name), temp = target + '.' + process.pid;
      await writeFile(temp, data, { mode: 0o600, signal });
      signal.throwIfAborted();
      await rename(temp, target);
    },
  };
  if (values['min-idle-seconds'] !== undefined) config.minIdleSeconds = Number(values['min-idle-seconds']);
  // The operator supplies the sandbox transport, trusted changed-path inspection and test runner.
  const driver = await require(resolve(values.driver))(config);
  return runBuilder(config, task, {
    ...driver,
    stateFiles,
    pi: driver.pi ?? createPiClient(driver),
    gate: driver.gate ?? createGateClient(config.gateSocket ?? config.baseUrl),
    clock: driver.clock ?? { now: () => Number(process.hrtime.bigint() / 1_000_000n), wait: (ms, { signal }) => wait(ms, undefined, { signal }),
      timeout: AbortSignal.timeout },
  });
}

if (require.main === module) {
  main().then(code => { process.exitCode = code; }, () => {
    console.error('builder stopped on a configuration or adapter error');
    process.exitCode = 1;
  });
}

module.exports = { runBuilder };
