'use strict';

const { spawn } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const fsp = require('node:fs/promises');
const path = require('node:path');

const SCRATCH = new Set(['PLAN.md', 'NOTES.md', 'STATE.json', 'HANDBACK.md']);
const IGNORE_DIRS = new Set(['.git', 'node_modules']);

function deniedError(message) {
  return Object.assign(new Error(message), { code: 'DENIED' });
}

function safeResolve(root, rel) {
  if (typeof rel !== 'string' || !rel || rel.includes('\0') || path.isAbsolute(rel)) {
    throw deniedError('path must be relative');
  }
  const full = path.resolve(root, rel);
  const base = path.resolve(root);
  if (full !== base && !full.startsWith(base + path.sep)) {
    throw deniedError('path escapes worktree');
  }
  return full;
}

function isContained(realBase, candidate) {
  return candidate === realBase || candidate.startsWith(realBase + path.sep);
}

async function resolveSafePath(workDir, rel, { allowFinalSymlink = false, allowMissing = false } = {}) {
  const base = path.resolve(workDir);
  const target = safeResolve(base, rel);
  const realBase = await fsp.realpath(base);
  const relNorm = path.relative(base, target);

  if (!relNorm) {
    if (!allowFinalSymlink) throw deniedError('path cannot be worktree root');
    return { realBase, realTarget: realBase, parts: [] };
  }

  const parts = relNorm.split(path.sep);
  let cur = base;
  for (let i = 0; i < parts.length; i++) {
    cur = path.join(cur, parts[i]);
    const isLast = i === parts.length - 1;
    let st;
    try {
      st = await fsp.lstat(cur);
    } catch (err) {
      if (err.code === 'ENOENT' && allowMissing) break;
      throw err;
    }
    if (st.isSymbolicLink() && (!isLast || !allowFinalSymlink)) {
      throw deniedError('symlink component not allowed');
    }
  }

  if (allowMissing) {
    return { realBase, target, parts };
  }

  if (allowFinalSymlink) {
    const realParent = await fsp.realpath(path.dirname(target));
    if (!isContained(realBase, realParent)) {
      throw deniedError('resolved parent escapes worktree');
    }
    return { realBase, realTarget: path.join(realParent, path.basename(target)), parts };
  }

  const realTarget = await fsp.realpath(target);
  if (!isContained(realBase, realTarget)) {
    throw deniedError('resolved path escapes worktree');
  }
  return { realBase, realTarget, parts };
}

async function walkFiles(root, dir = root, out = new Map()) {
  let entries;
  try {
    entries = await fsp.readdir(dir, { withFileTypes: true });
  } catch (err) {
    if (err.code === 'ENOENT') return out;
    throw err;
  }
  for (const entry of entries) {
    if (IGNORE_DIRS.has(entry.name)) continue;
    const full = path.join(dir, entry.name);
    const rel = path.relative(root, full).split(path.sep).join('/');
    if (SCRATCH.has(rel)) continue;
    if (entry.isSymbolicLink()) {
      out.set(rel, { full, symlink: true });
    } else if (entry.isDirectory()) {
      await walkFiles(root, full, out);
    } else if (entry.isFile()) {
      out.set(rel, { full, symlink: false });
    }
  }
  return out;
}

async function computeDiff(baseDir, workDir) {
  const [a, b] = await Promise.all([walkFiles(baseDir), walkFiles(workDir)]);
  const all = [...new Set([...a.keys(), ...b.keys()])].sort();
  const ns = [], rm = [], chunks = [];
  let lines = 0;
  for (const rel of all) {
    const inA = a.get(rel), inB = b.get(rel);
    if (inA && inB && !inA.symlink && !inB.symlink) {
      const [bufA, bufB] = await Promise.all([fsp.readFile(inA.full), fsp.readFile(inB.full)]);
      if (bufA.equals(bufB)) continue;
      const linesA = bufA.toString('utf8').split('\n');
      const linesB = bufB.toString('utf8').split('\n');
      const setA = new Set(linesA), setB = new Set(linesB);
      lines += linesA.filter(l => !setB.has(l)).length + linesB.filter(l => !setA.has(l)).length;
      ns.push('M', rel);
      rm.push(':100644 100644 0000 0000 M', rel);
      chunks.push(`--- a/${rel}\n+++ b/${rel}`);
    } else if (!inA && inB) {
      const mode = inB.symlink ? '120000' : '100644';
      if (!inB.symlink) lines += (await fsp.readFile(inB.full, 'utf8')).split('\n').length;
      ns.push('A', rel);
      rm.push(`:000000 ${mode} 0000 0000 A`, rel);
      chunks.push(`+++ b/${rel}`);
    } else if (inA && !inB) {
      const mode = inA.symlink ? '120000' : '100644';
      if (!inA.symlink) lines += (await fsp.readFile(inA.full, 'utf8')).split('\n').length;
      ns.push('D', rel);
      rm.push(`:${mode} 000000 0000 0000 D`, rel);
      chunks.push(`--- a/${rel}`);
    } else {
      const modeA = inA.symlink ? '120000' : '100644';
      const modeB = inB.symlink ? '120000' : '100644';
      ns.push('M', rel);
      rm.push(`:${modeA} ${modeB} 0000 0000 M`, rel);
      chunks.push(`--- a/${rel}\n+++ b/${rel}`);
    }
  }
  return {
    nameStatus: ns.length ? ns.join('\0') + '\0' : '',
    rawMode: rm.length ? rm.join('\0') + '\0' : '',
    lines,
    text: chunks.join('\n'),
  };
}

function runCommand(cmd, args, { cwd, env, signal }) {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    const onData = chunk => { out = (out + chunk.toString('utf8')).slice(-32768); };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    const onAbort = () => { child.kill('SIGTERM'); };
    signal?.addEventListener('abort', onAbort, { once: true });
    child.on('error', err => {
      signal?.removeEventListener('abort', onAbort);
      reject(err);
    });
    child.on('close', code => {
      signal?.removeEventListener('abort', onAbort);
      resolve({ code: code ?? 1, output: out });
    });
  });
}

function isBroadSharedDir(dir, homeDir) {
  const norm = path.resolve(dir);
  if (norm === '/' || norm === '/usr' || norm === '/opt' || norm === '/home' || norm === '/var' || norm === '/tmp') {
    return true;
  }
  if (homeDir) {
    const h = path.resolve(homeDir);
    if (norm === h || norm === path.join(h, '.local') || norm === path.join(h, '.local', 'opt')) {
      return true;
    }
  }
  return false;
}

function isUnderUsr(p) {
  const norm = path.resolve(p);
  return norm === '/usr' || norm.startsWith('/usr/');
}

function isInsideAny(candidate, roots) {
  const norm = path.resolve(candidate);
  return roots.some(r => r && (norm === path.resolve(r) || norm.startsWith(path.resolve(r) + path.sep)));
}

function buildBwrapRuntimeBinds({
  execPath = process.execPath,
  piCmd = 'pi',
  envPath = '/usr/local/bin:/usr/bin:/bin',
  homeDir = process.env['HOME'] || '',
  workDir = '',
  piConfigDir = '',
  realpathSync = fs.realpathSync,
  existsSync = fs.existsSync,
} = {}) {
  const extraRo = [];
  const bound = new Set();
  const rwRoots = [workDir, piConfigDir].filter(Boolean);
  const pathParts = String(envPath || '').split(':').filter(Boolean);
  const prependPath = [];

  const addRo = target => {
    if (!target || typeof target !== 'string') return;
    const norm = path.resolve(target);
    if (isUnderUsr(norm) || isInsideAny(norm, rwRoots)) return;
    // Skip if already bound or already inside an earlier ro-bind dir
    for (const prev of bound) {
      if (norm === prev || norm.startsWith(prev + path.sep)) return;
    }
    bound.add(norm);
    extraRo.push('--ro-bind', norm, norm);
  };

  const addPathDir = dir => {
    if (!dir) return;
    const norm = path.resolve(dir);
    if (!pathParts.includes(norm) && !prependPath.includes(norm)) prependPath.push(norm);
  };

  // 1. Bind Node runtime (dedicated install prefix when safe, else nodeBin only so ~/.local/share is never exposed).
  if (execPath && path.isAbsolute(execPath)) {
    try {
      const nodeReal = realpathSync(execPath);
      const nodeBin = path.dirname(nodeReal);
      const nodePrefix = path.dirname(nodeBin);
      if (!isUnderUsr(nodeReal)) {
        if (!isBroadSharedDir(nodePrefix, homeDir)) {
          addRo(nodePrefix);
        } else {
          addRo(nodeBin);
        }
        addPathDir(nodeBin);
      }
      if (path.resolve(execPath) !== path.resolve(nodeReal) && !isUnderUsr(execPath)) {
        addRo(execPath);
        addPathDir(path.dirname(execPath));
      }
    } catch {}
  }

  // 2. Resolve piCmd (absolute or bare command name on PATH) and ro-bind both link and real target.
  let resolvedPi = null;
  if (piCmd && path.isAbsolute(piCmd)) {
    resolvedPi = piCmd;
  } else if (piCmd && !piCmd.includes(path.sep)) {
    for (const dir of [...prependPath, ...pathParts]) {
      const cand = path.join(dir, piCmd);
      try {
        if (existsSync(cand)) { resolvedPi = cand; break; }
      } catch {}
    }
  }
  if (resolvedPi && !isUnderUsr(resolvedPi)) {
    try {
      const cmdReal = realpathSync(resolvedPi);
      addRo(resolvedPi);
      if (path.resolve(cmdReal) !== path.resolve(resolvedPi) && !isUnderUsr(cmdReal)) {
        addRo(cmdReal);
      }
      addPathDir(path.dirname(resolvedPi));
    } catch {}
  }

  const bwrapPath = [...prependPath, ...pathParts].join(':');
  return { extraRo, bwrapPath };
}

async function createDriver(config) {
  const workDir = path.resolve(config.workDir);
  const baseDir = path.resolve(config.baseDir ?? config.workDir);
  const stateDir = path.resolve(config.stateDir ?? (config.piConfigDir ? path.dirname(config.piConfigDir) : workDir));
  const piConfigDir = path.resolve(config.piConfigDir ?? path.join(stateDir, 'pi-config'));
  await fsp.mkdir(piConfigDir, { recursive: true, mode: 0o700 });

  let activeChild = null;

  return {
    fs: {
      async read(name, { signal } = {}) {
        let resolved;
        try {
          resolved = await resolveSafePath(workDir, name, { allowFinalSymlink: false, allowMissing: false });
        } catch (err) {
          if (err.code === 'ENOENT') return undefined;
          throw err;
        }
        const flags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0);
        let fh;
        try {
          fh = await fsp.open(resolved.realTarget, flags);
          return await fh.readFile({ encoding: 'utf8', signal });
        } catch (err) {
          if (err.code === 'ENOENT') return undefined;
          if (err.code === 'ELOOP') throw deniedError('symlink not allowed');
          throw err;
        } finally {
          await fh?.close().catch(() => {});
        }
      },
      async write(name, text, { signal } = {}) {
        const { realBase, target, parts } = await resolveSafePath(workDir, name, {
          allowFinalSymlink: false,
          allowMissing: true,
        });
        let dirCur = realBase;
        for (let i = 0; i < parts.length - 1; i++) {
          dirCur = path.join(dirCur, parts[i]);
          try {
            const st = await fsp.lstat(dirCur);
            if (st.isSymbolicLink()) throw deniedError('symlink component not allowed');
            if (!st.isDirectory()) throw Object.assign(new Error('not a directory'), { code: 'ENOTDIR' });
          } catch (err) {
            if (err.code !== 'ENOENT') throw err;
            await fsp.mkdir(dirCur);
          }
        }
        const realParent = await fsp.realpath(path.dirname(target));
        if (!isContained(realBase, realParent)) {
          throw deniedError('resolved parent escapes worktree');
        }
        const realTarget = path.join(realParent, path.basename(target));
        try {
          const st = await fsp.lstat(realTarget);
          if (st.isSymbolicLink()) throw deniedError('symlink target not allowed');
        } catch (err) {
          if (err.code !== 'ENOENT') throw err;
        }
        const tmp = path.join(
          realParent,
          `.${path.basename(target)}.tmp.${process.pid}.${crypto.randomBytes(6).toString('hex')}`,
        );
        const flags = fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL | (fs.constants.O_NOFOLLOW || 0);
        const fh = await fsp.open(tmp, flags, 0o666);
        try {
          await fh.writeFile(text, { encoding: 'utf8', signal });
        } catch (err) {
          await fh.close().catch(() => {});
          await fsp.unlink(tmp).catch(() => {});
          throw err;
        }
        await fh.close();
        try {
          const st = await fsp.lstat(realTarget);
          if (st.isSymbolicLink()) {
            await fsp.unlink(tmp).catch(() => {});
            throw deniedError('symlink target not allowed');
          }
        } catch (err) {
          if (err.code !== 'ENOENT') {
            await fsp.unlink(tmp).catch(() => {});
            throw err;
          }
        }
        await fsp.rename(tmp, realTarget);
      },
      async lstat(rel) {
        const { realTarget } = await resolveSafePath(workDir, rel, {
          allowFinalSymlink: true,
          allowMissing: false,
        });
        return fsp.lstat(realTarget);
      },
      async diff() {
        return computeDiff(baseDir, workDir);
      },
    },
    async setModels(models) {
      const target = path.join(piConfigDir, 'models.json');
      await fsp.writeFile(target, JSON.stringify(models, null, 2) + '\n', { mode: 0o600 });
    },
    async open({ args, signal }) {
      const piCmd = config.piCommand ?? 'pi';
      const piPrefix = Array.isArray(config.piArgs) ? config.piArgs : [];
      const env = {
        HOME: piConfigDir,
        PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin',
        PI_CODING_AGENT_DIR: piConfigDir,
      };
      const sandbox = config.sandbox ?? 'bwrap';
      let cmd = piCmd, cmdArgs = [...piPrefix, ...args];
      if (sandbox === 'bwrap') {
        const { extraRo, bwrapPath } = buildBwrapRuntimeBinds({
          execPath: process.execPath,
          piCmd,
          envPath: env.PATH,
          homeDir: process.env['HOME'] || '',
          workDir,
          piConfigDir,
        });
        cmd = 'bwrap';
        cmdArgs = [
          '--unshare-pid', '--die-with-parent', '--clearenv',
          '--setenv', 'HOME', piConfigDir,
          '--setenv', 'PATH', bwrapPath,
          '--setenv', 'PI_CODING_AGENT_DIR', piConfigDir,
          '--ro-bind', '/usr', '/usr',
          '--symlink', 'usr/bin', '/bin',
          '--symlink', 'usr/lib', '/lib',
          '--symlink', 'usr/lib64', '/lib64',
          '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp',
          ...extraRo,
          ...(config.piNodeModules ? ['--ro-bind', config.piNodeModules, config.piNodeModules] : []),
          '--bind', workDir, workDir,
          '--bind', piConfigDir, piConfigDir,
          '--chdir', workDir,
          '--', piCmd, ...piPrefix, ...args,
        ];
      } else if (sandbox !== 'none') {
        throw new Error(`unsupported sandbox mode: ${sandbox}`);
      }
      const child = spawn(cmd, cmdArgs, { cwd: workDir, env, stdio: ['pipe', 'pipe', 'pipe'] });
      activeChild = child;
      const close = () => new Promise(resolve => {
        if (child.exitCode !== null || child.killed) {
          if (activeChild === child) activeChild = null;
          return resolve();
        }
        child.once('close', () => {
          if (activeChild === child) activeChild = null;
          resolve();
        });
        child.kill('SIGTERM');
        setTimeout(() => { if (child.exitCode === null) child.kill('SIGKILL'); }, 1000).unref();
      });
      signal?.addEventListener('abort', () => { child.kill('SIGTERM'); }, { once: true });
      return { input: child.stdin, output: child.stdout, close };
    },
    async kill() {
      if (activeChild && activeChild.exitCode === null) {
        activeChild.kill('SIGKILL');
        activeChild = null;
      }
    },
    async runTest({ signal } = {}) {
      if (!config.testCmd) return { code: 0, output: '' };
      const testEnv = {
        PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin',
        HOME: stateDir,
      };
      if (config.testRunner) {
        return runCommand(config.testRunner, ['--timeout', '600', '--', config.testCmd],
          { cwd: workDir, env: testEnv, signal });
      }
      return runCommand('bash', ['-c', config.testCmd], { cwd: workDir, env: testEnv, signal });
    },
  };
}

module.exports = createDriver;
module.exports.createDriver = createDriver;
module.exports.computeDiff = computeDiff;
module.exports.safeResolve = safeResolve;
module.exports.buildBwrapRuntimeBinds = buildBwrapRuntimeBinds;
