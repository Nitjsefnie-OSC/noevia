#!/usr/bin/env node
'use strict';

const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const MAX_OUTPUT_BYTES = 64 * 1024;
const DEFAULT_TIMEOUT_SECONDS = 600;
const GIT_IDENTITY_ARGS = [
  '-c', 'user.name=batch-run',
  '-c', 'user.email=batch-run@example.invalid',
];

let activeChildPid = null;

function usageError(message) {
  const err = new Error(message);
  err.exitCode = 2;
  return err;
}

function appendTail(current, chunk) {
  const next = current + chunk.toString('utf8');
  if (next.length <= MAX_OUTPUT_BYTES) {
    return next;
  }
  return next.slice(next.length - MAX_OUTPUT_BYTES);
}

function killProcessGroup(pid) {
  if (!pid || pid <= 0) return;
  try {
    process.kill(-pid, 'SIGKILL');
  } catch (err) {
    if (err && err.code !== 'ESRCH') {
      try {
        process.kill(pid, 'SIGKILL');
      } catch (_) {
        // Ignore if already dead or inaccessible.
      }
    }
  }
}

function git(repoDir, args, options = {}) {
  const res = execFileSync('git', args, {
    cwd: repoDir,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    maxBuffer: 16 * 1024 * 1024,
    ...options,
  });
  return res.trim();
}

function gitSafe(repoDir, args) {
  try {
    const stdout = execFileSync('git', args, {
      cwd: repoDir,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      maxBuffer: 16 * 1024 * 1024,
    });
    return { ok: true, stdout: stdout.trim(), stderr: '' };
  } catch (err) {
    return {
      ok: false,
      stdout: typeof err.stdout === 'string' ? err.stdout.trim() : '',
      stderr: typeof err.stderr === 'string' ? err.stderr.trim() : '',
      status: typeof err.status === 'number' ? err.status : 1,
    };
  }
}

function resolveCommit(repoDir, ref) {
  const res = gitSafe(repoDir, ['rev-parse', '--verify', `${ref}^{commit}`]);
  if (!res.ok) {
    throw usageError(`Cannot resolve commit for ref "${ref}": ${res.stderr || 'not found'}`);
  }
  return res.stdout;
}

function resolveTree(repoDir, ref) {
  const res = gitSafe(repoDir, ['rev-parse', '--verify', `${ref}^{tree}`]);
  if (!res.ok) {
    throw usageError(`Cannot resolve tree for ref "${ref}": ${res.stderr || 'not found'}`);
  }
  return res.stdout.toLowerCase();
}

function resolveExpectedTree(repoDir, ref) {
  const res = gitSafe(repoDir, ['rev-parse', '--verify', `${ref}^{tree}`]);
  if (res.ok) {
    return res.stdout.toLowerCase();
  }
  if (/^([0-9a-f]{40}|[0-9a-f]{64})$/i.test(ref)) {
    return ref.toLowerCase();
  }
  throw usageError(`Cannot resolve tree for ref "${ref}": ${res.stderr || 'not found'}`);
}

function resetWorktree(wtDir, baseSha) {
  const abortRes = gitSafe(wtDir, ['merge', '--abort']);
  void abortRes;
  git(wtDir, ['checkout', '--detach', '--force', baseSha]);
  git(wtDir, ['clean', '-fdx']);
}

function mergeCandidates(wtDir, baseSha, candidates, skipConflicts) {
  resetWorktree(wtDir, baseSha);
  const included = [];
  const conflicts = [];

  for (const candidate of candidates) {
    const mergeArgs = [
      ...GIT_IDENTITY_ARGS,
      'merge',
      '--no-edit',
      '--no-ff',
      '-m', `batch-run merge ${candidate.ref}`,
      candidate.sha,
    ];
    const mergeRes = gitSafe(wtDir, mergeArgs);
    if (!mergeRes.ok) {
      const filesRes = gitSafe(wtDir, ['diff', '--name-only', '--diff-filter=U']);
      const conflictFiles = filesRes.ok && filesRes.stdout
        ? filesRes.stdout.split('\n').filter(Boolean)
        : [];
      gitSafe(wtDir, ['merge', '--abort']);
      conflicts.push({
        ref: candidate.ref,
        sha: candidate.sha,
        conflictFiles,
        message: mergeRes.stderr || mergeRes.stdout || 'merge conflict',
      });
      if (!skipConflicts) {
        return {
          ok: false,
          included,
          conflicts,
          abortedEarly: true,
          joinedCommit: null,
          joinedTree: null,
        };
      }
      continue;
    }
    included.push(candidate);
  }

  const joinedCommit = git(wtDir, ['rev-parse', 'HEAD']);
  const joinedTree = git(wtDir, ['rev-parse', 'HEAD^{tree}']).toLowerCase();
  return {
    ok: conflicts.length === 0,
    included,
    conflicts,
    abortedEarly: false,
    joinedCommit,
    joinedTree,
  };
}

function runTestCommand(wtDir, cmd, timeoutSeconds) {
  return new Promise((resolve) => {
    const startedAt = Date.now();
    let stdoutTail = '';
    let stderrTail = '';
    let timedOut = false;
    let settled = false;
    let timer = null;
    let closeFallbackTimer = null;

    const child = spawn('/bin/sh', ['-c', cmd], {
      cwd: wtDir,
      detached: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: process.env,
    });

    activeChildPid = child.pid;

    const finish = (exitCode, signal) => {
      if (settled) return;
      settled = true;
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      if (closeFallbackTimer) {
        clearTimeout(closeFallbackTimer);
        closeFallbackTimer = null;
      }
      killProcessGroup(child.pid);
      if (activeChildPid === child.pid) {
        activeChildPid = null;
      }
      if (child.stdout) child.stdout.destroy();
      if (child.stderr) child.stderr.destroy();
      const durationMs = Date.now() - startedAt;
      const ok = !timedOut && exitCode === 0 && signal === null;
      resolve({
        ok,
        exitCode: typeof exitCode === 'number' ? exitCode : null,
        signal: signal || null,
        timedOut,
        durationMs,
        stdoutTail,
        stderrTail,
      });
    };

    if (child.stdout) {
      child.stdout.on('data', (chunk) => {
        stdoutTail = appendTail(stdoutTail, chunk);
      });
    }
    if (child.stderr) {
      child.stderr.on('data', (chunk) => {
        stderrTail = appendTail(stderrTail, chunk);
      });
    }

    timer = setTimeout(() => {
      timedOut = true;
      killProcessGroup(child.pid);
    }, Math.max(1, Math.floor(timeoutSeconds * 1000)));

    child.on('error', (err) => {
      stderrTail = appendTail(stderrTail, err && err.message ? err.message : String(err));
      finish(1, null);
    });

    // Reap background descendants immediately when the shell exits so pipes cannot hang,
    // while letting 'close' drain buffered stdio before finalizing (with a bounded fallback).
    child.on('exit', (code, signal) => {
      killProcessGroup(child.pid);
      if (!settled && !closeFallbackTimer) {
        closeFallbackTimer = setTimeout(() => finish(code, signal), 250);
        if (typeof closeFallbackTimer.unref === 'function') {
          closeFallbackTimer.unref();
        }
      }
    });

    child.on('close', (code, signal) => {
      finish(code, signal);
    });
  });
}

function removeTempWorktree(repoDir, tempRoot, wtDir) {
  let removed = false;
  if (wtDir) {
    gitSafe(repoDir, ['worktree', 'remove', '--force', wtDir]);
  }
  if (tempRoot) {
    try {
      fs.rmSync(tempRoot, { recursive: true, force: true });
      removed = true;
    } catch (_) {
      removed = false;
    }
  }
  if (wtDir) {
    gitSafe(repoDir, ['worktree', 'prune']);
  }
  return removed;
}

function createTempWorktree(repoDir, baseSha) {
  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-batch-run-'));
  const wtDir = path.join(tempRoot, 'wt');
  try {
    git(repoDir, ['worktree', 'add', '--detach', wtDir, baseSha]);
  } catch (err) {
    removeTempWorktree(repoDir, tempRoot, wtDir);
    throw err;
  }
  return { tempRoot, wtDir };
}

function installSignalHandlers(cleanupFn) {
  const handler = (sig) => {
    if (activeChildPid) {
      killProcessGroup(activeChildPid);
      activeChildPid = null;
    }
    try {
      cleanupFn();
    } catch (_) {
      // Best-effort cleanup on termination.
    }
    process.exit(sig === 'SIGINT' ? 130 : 143);
  };
  process.once('SIGINT', handler);
  process.once('SIGTERM', handler);
  return () => {
    process.off('SIGINT', handler);
    process.off('SIGTERM', handler);
  };
}

async function runBatch(options) {
  const startedAt = Date.now();
  const repoDir = path.resolve(options.repo);
  const baseRef = options.base;
  const refs = options.refs;
  const cmd = options.cmd;
  const timeoutSeconds = options.timeout ?? DEFAULT_TIMEOUT_SECONDS;
  const bisectOnFail = options.bisectOnFail !== false;
  const skipConflicts = Boolean(options.skipConflicts);
  const keepWorktree = Boolean(options.keepWorktree);

  if (!fs.existsSync(repoDir)) {
    throw usageError(`Repository path does not exist: ${repoDir}`);
  }
  if (!Number.isFinite(timeoutSeconds) || timeoutSeconds <= 0) {
    throw usageError(`Invalid --timeout value: ${timeoutSeconds}`);
  }
  if (!Array.isArray(refs) || refs.length === 0) {
    throw usageError('At least one candidate ref is required (--refs ref1,ref2,...).');
  }
  const seen = new Set();
  for (const r of refs) {
    if (!r || typeof r !== 'string') {
      throw usageError('Candidate refs must be non-empty strings.');
    }
    if (seen.has(r)) {
      throw usageError(`Duplicate candidate ref: "${r}"`);
    }
    seen.add(r);
  }
  if (!cmd || typeof cmd !== 'string') {
    throw usageError('A test command is required (--cmd "<shell command>").');
  }

  const baseSha = resolveCommit(repoDir, baseRef);
  const baseTree = resolveTree(repoDir, baseSha);
  const resolvedCandidates = refs.map((ref) => ({
    ref,
    sha: resolveCommit(repoDir, ref),
  }));

  const candidateState = new Map(
    resolvedCandidates.map((c) => [
      c.ref,
      { ref: c.ref, sha: c.sha, status: 'untested', conflictFiles: [] },
    ])
  );

  const { tempRoot, wtDir } = createTempWorktree(repoDir, baseSha);
  let worktreeRemoved = false;
  let cleaned = false;

  const cleanup = () => {
    if (cleaned || keepWorktree) return;
    cleaned = true;
    worktreeRemoved = removeTempWorktree(repoDir, tempRoot, wtDir);
  };

  const detachSignals = options.installSignals ? installSignalHandlers(cleanup) : null;

  const bisectSteps = [];
  const memo = new Map();
  let runs = 0;

  let result;
  try {
    const batchMerge = mergeCandidates(wtDir, baseSha, resolvedCandidates, skipConflicts);
    for (const conflict of batchMerge.conflicts) {
      const entry = candidateState.get(conflict.ref);
      entry.status = 'conflict';
      entry.conflictFiles = conflict.conflictFiles;
    }

    if (batchMerge.abortedEarly || batchMerge.included.length === 0) {
      for (const c of resolvedCandidates) {
        const entry = candidateState.get(c.ref);
        if (entry.status === 'untested') {
          entry.status = 'skipped';
        }
      }
      result = {
        mode: 'batch',
        ok: false,
        status: 'conflict',
        baseRef,
        baseSha,
        baseTree,
        joinedCommit: null,
        joinedTree: null,
        candidates: resolvedCandidates.map((c) => candidateState.get(c.ref)),
        includedRefs: batchMerge.included.map((c) => c.ref),
        conflicts: batchMerge.conflicts,
        culprits: [],
        passed: [],
        interactions: [],
        baseFailed: false,
        runs: 0,
        batchRun: null,
        bisectSteps: [],
        totalDurationMs: Date.now() - startedAt,
        worktree: keepWorktree ? wtDir : null,
        worktreeRemoved: false,
      };
    } else {
      const batchTest = await runTestCommand(wtDir, cmd, timeoutSeconds);
      runs += 1;

      const batchRun = {
        ...batchTest,
        treeSha: batchMerge.joinedTree,
      };

      const included = batchMerge.included;
      const includedKey = included.map((c) => c.ref).join('\0');
      memo.set(includedKey, {
        status: batchTest.ok ? 'pass' : batchTest.timedOut ? 'timeout' : 'fail',
        ok: batchTest.ok,
        treeSha: batchMerge.joinedTree,
        run: batchTest,
      });

      if (batchTest.ok) {
        for (const c of included) {
          candidateState.get(c.ref).status = 'pass';
        }
        result = {
          mode: 'batch',
          ok: true,
          status: 'pass',
          baseRef,
          baseSha,
          baseTree,
          joinedCommit: batchMerge.joinedCommit,
          joinedTree: batchMerge.joinedTree,
          candidates: resolvedCandidates.map((c) => candidateState.get(c.ref)),
          includedRefs: included.map((c) => c.ref),
          conflicts: batchMerge.conflicts,
          culprits: [],
          passed: included.map((c) => c.ref),
          interactions: [],
          baseFailed: false,
          runs,
          batchRun,
          bisectSteps: [],
          totalDurationMs: Date.now() - startedAt,
          worktree: keepWorktree ? wtDir : null,
          worktreeRemoved: false,
        };
      } else {
        // Batch failed.
        const culprits = new Set();
        const passed = new Set();
        const interactions = [];
        let baseFailed = false;

        if (included.length === 1) {
          culprits.add(included[0].ref);
          candidateState.get(included[0].ref).status = 'culprit';
        } else if (bisectOnFail) {
          const evalSubset = async (subset) => {
            const key = subset.map((c) => c.ref).join('\0');
            if (memo.has(key)) return memo.get(key);

            const m = mergeCandidates(wtDir, baseSha, subset, false);
            if (!m.ok) {
              const stepRes = {
                status: 'conflict',
                ok: false,
                treeSha: null,
                conflicts: m.conflicts,
                run: null,
              };
              memo.set(key, stepRes);
              bisectSteps.push({
                step: bisectSteps.length + 1,
                refs: subset.map((c) => c.ref),
                shas: subset.map((c) => c.sha),
                status: 'conflict',
                ok: false,
                exitCode: null,
                timedOut: false,
                durationMs: 0,
                treeSha: null,
              });
              return stepRes;
            }

            const t = await runTestCommand(wtDir, cmd, timeoutSeconds);
            runs += 1;
            const status = t.ok ? 'pass' : t.timedOut ? 'timeout' : 'fail';
            const stepRes = { status, ok: t.ok, treeSha: m.joinedTree, run: t };
            memo.set(key, stepRes);
            bisectSteps.push({
              step: bisectSteps.length + 1,
              refs: subset.map((c) => c.ref),
              shas: subset.map((c) => c.sha),
              status,
              ok: t.ok,
              exitCode: t.exitCode,
              timedOut: t.timedOut,
              durationMs: t.durationMs,
              treeSha: m.joinedTree,
            });

            if (t.ok) {
              for (const c of subset) {
                passed.add(c.ref);
                if (!culprits.has(c.ref)) {
                  candidateState.get(c.ref).status = 'pass';
                }
              }
            }
            return stepRes;
          };

          const isolate = async (subset) => {
            if (subset.length === 1) {
              const ref = subset[0].ref;
              culprits.add(ref);
              candidateState.get(ref).status = 'culprit';
              return;
            }
            const mid = Math.ceil(subset.length / 2);
            const left = subset.slice(0, mid);
            const right = subset.slice(mid);

            const leftRes = await evalSubset(left);
            const rightRes = await evalSubset(right);

            if (!leftRes.ok && leftRes.status !== 'conflict') {
              await isolate(left);
            }
            if (!rightRes.ok && rightRes.status !== 'conflict') {
              await isolate(right);
            }
            if (leftRes.ok && rightRes.ok) {
              interactions.push({ refs: subset.map((c) => c.ref) });
              for (const c of subset) {
                passed.delete(c.ref);
                if (!culprits.has(c.ref)) {
                  candidateState.get(c.ref).status = 'interaction';
                }
              }
            }
          };

          await isolate(included);

          // Only check the base itself when every included candidate failed solo.
          if (culprits.size === included.length && included.length >= 2) {
            resetWorktree(wtDir, baseSha);
            const baseTest = await runTestCommand(wtDir, cmd, timeoutSeconds);
            runs += 1;
            baseFailed = !baseTest.ok;
            bisectSteps.push({
              step: bisectSteps.length + 1,
              refs: [baseRef],
              shas: [baseSha],
              status: baseTest.ok ? 'pass' : baseTest.timedOut ? 'timeout' : 'fail',
              ok: baseTest.ok,
              exitCode: baseTest.exitCode,
              timedOut: baseTest.timedOut,
              durationMs: baseTest.durationMs,
              treeSha: baseTree,
            });
            if (baseFailed) {
              culprits.clear();
              passed.clear();
              for (const c of included) {
                candidateState.get(c.ref).status = 'base-fail';
              }
            }
          }

          // If caller asked to keep the worktree, restore the full joined commit for inspection.
          if (keepWorktree && batchMerge.joinedCommit) {
            resetWorktree(wtDir, batchMerge.joinedCommit);
          }
        }

        const culpritList = baseFailed
          ? []
          : included.map((c) => c.ref).filter((r) => culprits.has(r));
        const passedList = baseFailed
          ? []
          : included.map((c) => c.ref).filter((r) => candidateState.get(r).status === 'pass');

        let overallStatus = batchTest.timedOut ? 'timeout' : 'fail';
        if (baseFailed) {
          overallStatus = 'base-fail';
        } else if (interactions.length > 0 && culpritList.length === 0) {
          overallStatus = 'interaction';
        }

        result = {
          mode: 'batch',
          ok: false,
          status: overallStatus,
          baseRef,
          baseSha,
          baseTree,
          joinedCommit: batchMerge.joinedCommit,
          joinedTree: batchMerge.joinedTree,
          candidates: resolvedCandidates.map((c) => candidateState.get(c.ref)),
          includedRefs: included.map((c) => c.ref),
          conflicts: batchMerge.conflicts,
          culprits: culpritList,
          passed: passedList,
          interactions,
          baseFailed,
          runs,
          batchRun,
          bisectSteps,
          totalDurationMs: Date.now() - startedAt,
          worktree: keepWorktree ? wtDir : null,
          worktreeRemoved: false,
        };
      }
    }
  } finally {
    if (detachSignals) detachSignals();
    cleanup();
  }

  result.worktreeRemoved = worktreeRemoved;
  if (worktreeRemoved) {
    result.worktree = null;
  }
  return result;
}

function verifyTree(options) {
  const repoDir = path.resolve(options.repo);
  if (!fs.existsSync(repoDir)) {
    throw usageError(`Repository path does not exist: ${repoDir}`);
  }
  if (!options.testedTree) {
    throw usageError('Missing --tested-tree <tree-sha>.');
  }
  if (!options.target) {
    throw usageError('Missing --target <ref>.');
  }

  const testedTree = resolveExpectedTree(repoDir, options.testedTree);
  const targetCommit = resolveCommit(repoDir, options.target);
  const targetTree = resolveTree(repoDir, targetCommit);
  const ok = testedTree === targetTree;

  return {
    mode: 'verify-tree',
    ok,
    status: ok ? 'match' : 'mismatch',
    testedTree,
    targetRef: options.target,
    targetCommit,
    targetTree,
    message: ok
      ? `Target "${options.target}" tree (${targetTree}) matches tested tree.`
      : `Target "${options.target}" tree (${targetTree}) does NOT match tested tree (${testedTree}).`,
  };
}

function parseArgs(argv) {
  const opts = {
    verifyTree: false,
    repo: null,
    base: null,
    refs: [],
    cmd: null,
    timeout: DEFAULT_TIMEOUT_SECONDS,
    bisectOnFail: true,
    skipConflicts: false,
    keepWorktree: false,
    json: false,
    testedTree: null,
    target: null,
    help: false,
  };

  const requireValue = (flag, idx) => {
    if (idx + 1 >= argv.length) {
      throw usageError(`Flag ${flag} requires a value.`);
    }
    return argv[idx + 1];
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') {
      opts.help = true;
    } else if (arg === '--verify-tree') {
      opts.verifyTree = true;
      if (i + 1 < argv.length && !argv[i + 1].startsWith('-')) {
        opts.target = argv[++i];
      }
    } else if (arg === '--repo') {
      opts.repo = requireValue(arg, i);
      i += 1;
    } else if (arg === '--base') {
      opts.base = requireValue(arg, i);
      i += 1;
    } else if (arg === '--refs') {
      const raw = requireValue(arg, i);
      i += 1;
      for (const piece of raw.split(',')) {
        const trimmed = piece.trim();
        if (trimmed) opts.refs.push(trimmed);
      }
    } else if (arg === '--cmd') {
      opts.cmd = requireValue(arg, i);
      i += 1;
    } else if (arg === '--timeout') {
      const raw = requireValue(arg, i);
      i += 1;
      const parsed = Number(raw);
      if (!Number.isFinite(parsed) || parsed <= 0) {
        throw usageError(`Invalid --timeout value: "${raw}"`);
      }
      opts.timeout = parsed;
    } else if (arg === '--no-bisect') {
      opts.bisectOnFail = false;
    } else if (arg === '--bisect-on-fail') {
      opts.bisectOnFail = true;
    } else if (arg === '--skip-conflicts') {
      opts.skipConflicts = true;
    } else if (arg === '--keep-worktree') {
      opts.keepWorktree = true;
    } else if (arg === '--json') {
      opts.json = true;
    } else if (arg === '--tested-tree') {
      opts.testedTree = requireValue(arg, i);
      i += 1;
    } else if (arg === '--target') {
      opts.target = requireValue(arg, i);
      i += 1;
    } else {
      throw usageError(`Unknown argument: "${arg}"`);
    }
  }

  return opts;
}

function formatUsage() {
  return [
    'Usage:',
    '  node tools/batch-run/batch-run.cjs --repo <path> --base <ref> --refs <ref1,ref2,...> --cmd "<shell command>" [options]',
    '  node tools/batch-run/batch-run.cjs --verify-tree --repo <path> --tested-tree <tree-sha> --target <ref> [--json]',
    '',
    'Options:',
    '  --timeout <seconds>   Test command timeout (default: 600)',
    '  --bisect-on-fail      Isolate culprit(s) on red via binary bisect (default: on)',
    '  --no-bisect           Skip bisect when the batched run fails',
    '  --skip-conflicts      Record conflicting refs and continue merging the rest (default: fail fast)',
    '  --keep-worktree       Preserve the temporary worktree for inspection',
    '  --json                Emit machine-readable JSON receipt',
    '  --help                Show this help text',
  ].join('\n');
}

function formatBatchSummary(result) {
  const lines = [];
  lines.push(`Batch run: ${result.ok ? 'PASS' : `FAIL (${result.status})`}`);
  lines.push(`Base: ${result.baseRef} (${result.baseSha})`);
  if (result.joinedTree) {
    lines.push(`Joined tree: ${result.joinedTree}`);
  }
  lines.push(`Candidates (${result.candidates.length}):`);
  for (const c of result.candidates) {
    const extra = c.conflictFiles && c.conflictFiles.length
      ? ` [files: ${c.conflictFiles.join(', ')}]`
      : '';
    lines.push(`  - ${c.ref} (${c.sha.slice(0, 12)}): ${c.status}${extra}`);
  }
  lines.push(`Runs: ${result.runs} | Wall time: ${result.totalDurationMs} ms`);
  if (result.culprits.length > 0) {
    lines.push(`Culprit(s): ${result.culprits.join(', ')}`);
  }
  if (result.passed.length > 0) {
    lines.push(`Passed: ${result.passed.join(', ')}`);
  }
  if (result.interactions.length > 0) {
    lines.push(`Interaction failure group(s): ${result.interactions.map((g) => g.refs.join(' + ')).join('; ')}`);
  }
  if (result.baseFailed) {
    lines.push('Base itself failed the test command.');
  }
  if (result.bisectSteps.length > 0) {
    lines.push(`Bisect steps (${result.bisectSteps.length}):`);
    for (const s of result.bisectSteps) {
      lines.push(`  #${s.step}: [${s.refs.join(', ')}] -> ${s.status} (${s.durationMs} ms)`);
    }
  }
  if (result.worktree) {
    lines.push(`Worktree kept at: ${result.worktree}`);
  }
  return lines.join('\n');
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    process.stdout.write(`${formatUsage()}\n`);
    return;
  }

  if (opts.verifyTree) {
    if (!opts.repo) throw usageError('Missing --repo <path>.');
    const receipt = verifyTree(opts);
    if (opts.json) {
      process.stdout.write(`${JSON.stringify(receipt, null, 2)}\n`);
    } else {
      process.stdout.write(`${receipt.ok ? 'MATCH' : 'MISMATCH'}: ${receipt.message}\n`);
    }
    process.exitCode = receipt.ok ? 0 : 1;
    return;
  }

  if (!opts.repo) throw usageError('Missing --repo <path>.');
  if (!opts.base) throw usageError('Missing --base <ref>.');
  if (opts.refs.length === 0) throw usageError('Missing --refs <ref1,ref2,...>.');
  if (!opts.cmd) throw usageError('Missing --cmd "<shell command>".');

  const receipt = await runBatch({
    ...opts,
    installSignals: true,
  });
  if (opts.json) {
    process.stdout.write(`${JSON.stringify(receipt, null, 2)}\n`);
  } else {
    process.stdout.write(`${formatBatchSummary(receipt)}\n`);
  }
  process.exitCode = receipt.ok ? 0 : 1;
}

if (require.main === module) {
  main().catch((err) => {
    const code = err && typeof err.exitCode === 'number' ? err.exitCode : 2;
    process.stderr.write(`batch-run error: ${err && err.message ? err.message : String(err)}\n`);
    process.exit(code);
  });
}

module.exports = {
  runBatch,
  verifyTree,
  parseArgs,
};
