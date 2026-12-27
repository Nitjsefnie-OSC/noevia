#!/usr/bin/env node
'use strict';

// Deterministic, zero-dependency affected-test selector for Noevia (A77 Step 3).
// Decides which tests a change affects while working, and fails safe to a full
// run whenever a shared file, sensitive path, release mode, or unknown path is seen.
//
// CLI:
//   node tools/affected-tests/select.cjs --base <ref> [--head <ref>] [--files p1,p2,...] [--json] [--mode working|release] [--repo <dir>]

const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const BASE_PAGE_ROOMS = Object.freeze([
  'v2-code-tab',
  'v2-approval-card',
  'v2-novie-home',
  'v2-appearance-page',
]);

const KNOWN_SERVICES = Object.freeze([
  'diary',
  'docling',
  'laya',
  'model-manager',
  'ocr',
]);

const MODEL_MANAGER_CRATES = Object.freeze([
  'model-manager-proxy',
  'noevia-model-manager',
  'model-autoconfig',
  'model-files',
  'backend-telemetry',
  'gguf',
]);

const CLIENT_TEST_ESCALATION_THRESHOLD = 80;
const SERVER_TEST_ESCALATION_THRESHOLD = 60;

const EXACT_FULL_RUN_FILES = new Set([
  'package.json',
  'package-lock.json',
  'Cargo.toml',
  'Cargo.lock',
  'rs/Cargo.toml',
  'rs/Cargo.lock',
  'rs/rust-toolchain.toml',
  'build/web.Dockerfile',
  'release/versions.lock',
  'web/package.json',
  'web/package-lock.json',
  'web/tsconfig.json',
  'core/server/dav-parse.lock',
  'web/tests/hermetic-network.cjs',
  'core/tests/hermetic-network.cjs',
  'web/qa/ports.cjs',
  'web/qa/v2-stub-server.cjs',
  'web/qa/run.cjs',
  'web/scripts/qa-ci/run.cjs',
  'web/scripts/run-page-rooms.cjs',
  'web/qa/ci-buildhost.sh',
]);

const FULL_RUN_PATTERNS = Object.freeze([
  { pattern: 'compose*.yaml', regex: /^compose[^/]*\.yaml$/ },
  { pattern: 'web/vite*.ts', regex: /^web\/vite[^/]*\.ts$/ },
  { pattern: 'core/server/package*.json', regex: /^core\/server\/package[^/]*\.json$/ },
  { pattern: 'core/contracts/**', regex: /^core\/contracts\// },
  { pattern: 'rs/contracts/**', regex: /^rs\/contracts\// },
  { pattern: 'web/contracts/**', regex: /^web\/contracts\// },
  { pattern: 'deploy/tools/**', regex: /^deploy\/tools\// },
  { pattern: 'deploy/release-kit/**', regex: /^deploy\/release-kit\// },
]);

// Sensitive auth / sign-in / security paths always force a full run.
// Uses boundary matching after splitting camelCase/PascalCase so words like
// "authority" do not false-trigger while "CliSignInTerminal" and "oauth" do.
const SENSITIVE_PATTERNS = Object.freeze([
  { pattern: '**/auth*', regex: /(?:^|[-_.])auth(?:n|z)?(?=$|[-_.])/i },
  { pattern: '**/oauth*', regex: /(?:^|[-_.])oauth\d*(?=$|[-_.])/i },
  { pattern: '**/webauthn*', regex: /(?:^|[-_.])webauthn(?=$|[-_.])/i },
  { pattern: '**/passkey*', regex: /(?:^|[-_.])passkeys?(?=$|[-_.])/i },
  { pattern: '**/signin*', regex: /(?:^|[-_.])signin/i },
  { pattern: '**/sign-in*', regex: /(?:^|[-_.])sign-in/i },
  { pattern: '**/session*', regex: /(?:^|[-_.])session/i },
  { pattern: '**/cookie*', regex: /(?:^|[-_.])cookie/i },
  { pattern: '**/security*', regex: /(?:^|[-_.])security/i },
  { pattern: '**/csrf*', regex: /(?:^|[-_.])csrf/i },
]);

const WEB_CORE_ENTRY_BASENAMES = new Set([
  'main.tsx',
  'App.tsx',
  'api.ts',
]);

// App-wide shell/lazy router boundaries: when a leaf module is changed,
// stop reverse-import expansion at these files so we do not pull in the entire app.
// Editing any of these files directly still escalates (for core entries) or traces normally.
const WEB_PROPAGATION_BARRIERS = new Set([
  'web/src/v2/main.tsx',
  'web/src/v2/App.tsx',
  'web/src/v2/shell/AppShell.tsx',
  'web/src/v2/shell/Shell.tsx',
  'web/src/v2/shell/lazy.tsx',
  'web/src/v2/data/session.tsx',
  'web/src/v2/shell/shell-context.tsx',
]);

const CORE_PROPAGATION_BARRIERS = new Set([
  'core/server/index.cjs',
  'core/server/app.cjs',
  'core/server/db.cjs',
]);

const WEB_CORE_ENTRY_PREFIXES = ['store', 'i18n', 'router'];

const CORE_ENTRY_BASENAMES = new Set([
  'index.cjs',
  'app.cjs',
  'db.cjs',
]);

const CORE_ENTRY_PREFIXES = ['auth', 'storage'];

const GENERIC_TOKENS = new Set([
  'index', 'types', 'type', 'utils', 'util', 'helpers', 'helper',
  'main', 'common', 'config', 'constants', 'constant', 'styles', 'style',
  'state', 'data', 'copy', 'model', 'models', 'form', 'view', 'page',
  'card', 'cards', 'bar', 'list', 'menu', 'item', 'node', 'text', 'link',
  'links', 'icon', 'icons', 'mark', 'line', 'lines', 'home', 'chat', 'code',
  'tabs', 'tab', 'keys', 'key', 'api', 'lib', 'app', 'store', 'router',
  'i18n', 'errors', 'error', 'panel', 'sheet', 'dialog', 'button', 'input',
  'modal', 'table', 'header', 'footer', 'shell', 'layout', 'theme', 'themes',
  'colors', 'color', 'fonts', 'font', 'shape', 'motion', 'notes', 'note',
  'files', 'file', 'search', 'share', 'trash', 'draft', 'drafts', 'queue',
  'frame', 'badge', 'chips', 'status', 'focus', 'scroll', 'switch', 'toggle',
  'picker', 'select', 'preview', 'meter', 'steps', 'step', 'route', 'routes',
  'format', 'parse', 'check', 'guard', 'watch', 'poller', 'poll', 'cache',
  'client', 'server', 'worker', 'tasks', 'task', 'agent', 'agents', 'admin',
  'settings', 'account', 'device', 'devices', 'engine', 'diary', 'novie',
  'browser', 'window', 'screen', 'media', 'image', 'images', 'audio', 'video',
  'download', 'upload', 'export', 'import', 'backup', 'restore', 'setup',
]);

const WEB_SOURCE_EXTS = ['.ts', '.tsx', '.js', '.jsx', '.mjs', '.cjs', '.json', '.css'];
const CORE_SOURCE_EXTS = ['.cjs', '.js', '.json'];

function toPosix(p) {
  return String(p || '').replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+/g, '/').trim();
}

function escapeRegExp(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function walkFiles(dir, predicate, results = []) {
  if (!fs.existsSync(dir)) return results;
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return results;
  }
  entries.sort((a, b) => a.name.localeCompare(b.name));
  for (const entry of entries) {
    if (entry.name === 'node_modules' || entry.name === '.git' || entry.name === 'dist' || entry.name === 'target') {
      continue;
    }
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkFiles(full, predicate, results);
    } else if (entry.isFile() && (!predicate || predicate(full))) {
      results.push(full);
    }
  }
  return results;
}

function readTextSafe(filePath) {
  try {
    return fs.readFileSync(filePath, 'utf8');
  } catch {
    return '';
  }
}

// Strip JS/TS block and line comments while keeping string literals (like http:// URLs) intact.
function stripComments(source) {
  let out = '';
  let i = 0;
  const n = source.length;
  let quote = null;
  while (i < n) {
    const ch = source[i];
    const next = source[i + 1];
    if (quote) {
      out += ch;
      if (ch === '\\' && i + 1 < n) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === quote) quote = null;
      i++;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === '`') {
      quote = ch;
      out += ch;
      i++;
      continue;
    }
    if (ch === '/' && next === '/') {
      i += 2;
      while (i < n && source[i] !== '\n') i++;
      continue;
    }
    if (ch === '/' && next === '*') {
      i += 2;
      while (i < n && !(source[i] === '*' && source[i + 1] === '/')) {
        if (source[i] === '\n') out += '\n';
        i++;
      }
      i += 2;
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

function matchSensitivePattern(relPath) {
  const segments = relPath.split('/');
  for (const seg of segments) {
    const norm = seg
      .replace(/([a-z0-9])([A-Z])/g, '$1-$2')
      .replace(/([A-Z]+)([A-Z][a-z])/g, '$1-$2');
    for (const entry of SENSITIVE_PATTERNS) {
      if (entry.regex.test(norm)) {
        return entry.pattern;
      }
    }
  }
  return null;
}

function matchFullRunTrigger(relPath) {
  if (EXACT_FULL_RUN_FILES.has(relPath)) {
    return { code: 'shared_config', detail: `Shared build/config/lock file: ${relPath}`, file: relPath };
  }
  for (const entry of FULL_RUN_PATTERNS) {
    if (entry.regex.test(relPath)) {
      return { code: 'shared_config', detail: `Matched shared trigger ${entry.pattern}`, file: relPath };
    }
  }
  const sensitive = matchSensitivePattern(relPath);
  if (sensitive) {
    return { code: 'sensitive_path', detail: `Matched sensitive path pattern ${sensitive}`, file: relPath };
  }
  return null;
}

function resolveWithExts(basePath, exts, fileSet) {
  const norm = toPosix(basePath);
  if (fileSet.has(norm)) return norm;
  for (const ext of exts) {
    if (fileSet.has(norm + ext)) return norm + ext;
  }
  for (const ext of exts) {
    if (fileSet.has(`${norm}/index${ext}`)) return `${norm}/index${ext}`;
  }
  return null;
}

// ---------- Rust workspace Cargo.toml dependency graph ----------

function stripTomlComment(line) {
  let quote = null;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (quote) {
      if (ch === '\\' && quote === '"') {
        i++;
        continue;
      }
      if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '#') {
      return line.slice(0, i);
    }
  }
  return line;
}

function parseCargoToml(content) {
  let packageName = null;
  const pathDeps = [];
  let section = '';
  let isDepSection = false;
  let pendingPackage = null;
  let pendingPath = null;

  const isTargetDepHeader = (sec) =>
    sec === 'dependencies' ||
    sec === 'dev-dependencies' ||
    sec === 'build-dependencies' ||
    /^target\.(?:'[^']*'|"[^"]*"|[^.]+)\.(?:dev-|build-)?dependencies$/.test(sec);

  const flushSubDep = () => {
    if (pendingPath) {
      pathDeps.push({ path: pendingPath, package: pendingPackage || null });
    }
    pendingPackage = null;
    pendingPath = null;
  };

  for (const rawLine of content.split(/\r?\n/)) {
    const line = stripTomlComment(rawLine).trim();
    if (!line) continue;

    if (line.startsWith('[')) {
      flushSubDep();
      if (line.startsWith('[[')) {
        section = line.replace(/^\[\[|\]\]$/g, '').trim();
        isDepSection = false;
        continue;
      }
      section = line.slice(1, line.indexOf(']')).trim();
      isDepSection = isTargetDepHeader(section);
      continue;
    }

    if (section === 'package') {
      const m = line.match(/^name\s*=\s*["']([^"']+)["']/);
      if (m && !packageName) packageName = m[1];
      continue;
    }

    if (isDepSection) {
      // Inline table: foo = { path = "../foo", package = "real-foo" }
      const pathMatch = line.match(/\bpath\s*=\s*["']([^"']+)["']/);
      if (pathMatch) {
        const pkgMatch = line.match(/\bpackage\s*=\s*["']([^"']+)["']/);
        pathDeps.push({ path: pathMatch[1], package: pkgMatch ? pkgMatch[1] : null });
      }
      continue;
    }

    // Table-style dep: [dependencies.foo] / [dev-dependencies.foo]
    if (/^(?:target\.(?:'[^']*'|"[^"]*"|[^.]+)\.)?(?:dev-|build-)?dependencies\.[^.]+$/.test(section)) {
      const pathMatch = line.match(/^path\s*=\s*["']([^"']+)["']/);
      if (pathMatch) pendingPath = pathMatch[1];
      const pkgMatch = line.match(/^package\s*=\s*["']([^"']+)["']/);
      if (pkgMatch) pendingPackage = pkgMatch[1];
    }
  }
  flushSubDep();

  return { packageName, pathDeps };
}

function buildRustGraph(repoRoot) {
  const rsRoot = path.join(repoRoot, 'rs');
  const memberDirs = [];

  for (const group of ['crates', 'bins']) {
    const groupDir = path.join(rsRoot, group);
    if (!fs.existsSync(groupDir)) continue;
    for (const entry of fs.readdirSync(groupDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const manifest = path.join(groupDir, entry.name, 'Cargo.toml');
      if (fs.existsSync(manifest)) {
        memberDirs.push({
          relDir: `rs/${group}/${entry.name}`,
          absDir: path.join(groupDir, entry.name),
          manifest,
        });
      }
    }
  }

  const replayManifest = path.join(rsRoot, 'tools', 'replay', 'Cargo.toml');
  if (fs.existsSync(replayManifest)) {
    memberDirs.push({
      relDir: 'rs/tools/replay',
      absDir: path.join(rsRoot, 'tools', 'replay'),
      manifest: replayManifest,
    });
  }

  const dirToPkg = new Map();
  const pkgToInfo = new Map();
  const reverseDeps = new Map(); // depPkg -> Set<dependentPkg>

  for (const m of memberDirs) {
    const parsed = parseCargoToml(readTextSafe(m.manifest));
    const pkgName = parsed.packageName || path.basename(m.relDir);
    const normAbs = path.resolve(m.absDir);
    dirToPkg.set(normAbs, pkgName);
    pkgToInfo.set(pkgName, { pkgName, relDir: m.relDir, absDir: normAbs, rawDeps: parsed.pathDeps });
    reverseDeps.set(pkgName, new Set());
  }

  for (const info of pkgToInfo.values()) {
    for (const dep of info.rawDeps) {
      const targetAbs = path.resolve(info.absDir, dep.path);
      const depPkg = dirToPkg.get(targetAbs) || (dep.package && pkgToInfo.has(dep.package) ? dep.package : null);
      if (depPkg && reverseDeps.has(depPkg) && depPkg !== info.pkgName) {
        reverseDeps.get(depPkg).add(info.pkgName);
      }
    }
  }

  return { dirToPkg, pkgToInfo, reverseDeps };
}

function expandRustReverseDeps(seedPackages, reverseDeps) {
  const visited = new Set();
  const queue = [];
  for (const pkg of seedPackages) {
    if (reverseDeps.has(pkg) && !visited.has(pkg)) {
      visited.add(pkg);
      queue.push(pkg);
    }
  }
  while (queue.length > 0) {
    const curr = queue.shift();
    const deps = reverseDeps.get(curr);
    if (!deps) continue;
    for (const dependent of deps) {
      if (!visited.has(dependent)) {
        visited.add(dependent);
        queue.push(dependent);
      }
    }
  }
  return Array.from(visited).sort();
}

// ---------- Web static import + test reference graph ----------

function extractWebSpecifiers(source) {
  const specs = new Set();
  // ES import/export ... from '...' (avoid crossing ';' so side-effect imports stay separate)
  const fromRe = /\b(?:import|export)\s+(?:type\s+)?[^;]*?\s+from\s+['"]([^'"]+)['"]/g;
  let m;
  while ((m = fromRe.exec(source)) !== null) {
    specs.add(m[1]);
  }
  // Side-effect imports: import './foo.css';
  const sideEffectRe = /\bimport\s+['"]([^'"]+)['"]/g;
  while ((m = sideEffectRe.exec(source)) !== null) {
    specs.add(m[1]);
  }
  // Dynamic import('...') and require('...')
  const callRe = /\b(?:import|require)\s*\(\s*['"]([^'"]+)['"]\s*\)/g;
  while ((m = callRe.exec(source)) !== null) {
    specs.add(m[1]);
  }
  // Vite SSR test helpers: ssrLoadModule('/src/...'), d.ssr('/src/...')
  const ssrRe = /\b(?:ssrLoadModule|ssr)\s*\(\s*['"]([^'"]+)['"]\s*\)/g;
  while ((m = ssrRe.exec(source)) !== null) {
    specs.add(m[1]);
  }
  return Array.from(specs);
}

function extractWebSrcPathRefs(content) {
  const refs = new Set();
  const re = /(?:^|['"`\s(/])src\/((?:v2|shared)\/[A-Za-z0-9_./-]+)/g;
  let m;
  while ((m = re.exec(content)) !== null) {
    const cleaned = m[1].replace(/[.,:;!?)]+$/, '');
    refs.add(`web/src/${cleaned}`);
  }
  return Array.from(refs);
}

function isWebCoreEntry(relPath) {
  const base = path.posix.basename(relPath);
  if (WEB_CORE_ENTRY_BASENAMES.has(base)) return true;
  if (/^web\/src\/(?:v2|shared)\/i18n\//.test(relPath)) return true;
  if (/^web\/src\/v2\/[^/]+\.css$/.test(relPath)) return true;
  const stem = base.replace(/\.[^.]+$/, '').toLowerCase();
  return WEB_CORE_ENTRY_PREFIXES.some((p) => stem.startsWith(p));
}

function readQaSkippedSet(repoRoot) {
  const skipFile = path.join(repoRoot, 'web', 'scripts', 'qa-ci', 'skip.txt');
  const skipped = new Set(['v2-stub-server']);
  const text = readTextSafe(skipFile);
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const m = /^(\S+)\s+/.exec(line);
    if (m) skipped.add(m[1].replace(/\.cjs$/, ''));
  }
  return skipped;
}

function analyzeWeb(repoRoot, webChangedFiles) {
  const result = {
    typecheck: false,
    clientTests: [],
    clientFull: false,
    pageRooms: [],
    escalationReasons: [],
  };

  if (webChangedFiles.length === 0) return result;

  const webRoot = path.join(repoRoot, 'web');
  const srcRoot = path.join(webRoot, 'src');
  const clientTestDir = path.join(webRoot, 'tests', 'client');
  const qaDir = path.join(webRoot, 'qa');
  const skippedQaRooms = readQaSkippedSet(repoRoot);

  const directTests = new Set();
  const changedHelpers = new Set();
  const changedPageRooms = new Set();
  const changedSrcFiles = new Set();
  const changedSharedQa = new Set();

  let needClientFull = false;
  let needBaseRooms = false;

  const knownQaShared = new Set([
    'steady.cjs', 'live-proxy.cjs', 'mail-stub.cjs', 'diary-talk-play.cjs',
    'novie-screen-stub.cjs', 'novie-tab-stub.cjs', 'project-was.cjs',
  ]);

  for (const rel of webChangedFiles) {
    if (/^web\/src\//.test(rel)) {
      if (/\.(?:ts|tsx|d\.ts)$/.test(rel)) {
        result.typecheck = true;
      }
      changedSrcFiles.add(rel);
      if (isWebCoreEntry(rel)) {
        needClientFull = true;
        needBaseRooms = true;
        result.escalationReasons.push({
          code: 'web_core_entry',
          detail: `Core web entry or global asset changed: ${rel}`,
          file: rel,
        });
      }
    } else if (/^web\/tests\/client\/[^/]+\.test\.cjs$/.test(rel)) {
      directTests.add(rel);
    } else if (/^web\/tests\/client\/[^/]+\.cjs$/.test(rel)) {
      changedHelpers.add(rel);
    } else if (/^web\/scripts\//.test(rel)) {
      result.typecheck = true;
      needClientFull = true;
      needBaseRooms = true;
      result.escalationReasons.push({
        code: 'web_scripts',
        detail: `Web build/lint script changed: ${rel}`,
        file: rel,
      });
    } else if (/^web\/qa\/[^/]+\.cjs$/.test(rel)) {
      const base = path.posix.basename(rel);
      const stem = base.replace(/\.cjs$/, '');
      if (knownQaShared.has(base)) {
        changedSharedQa.add(rel);
      } else if (skippedQaRooms.has(stem)) {
        needBaseRooms = true;
        result.escalationReasons.push({
          code: 'web_qa_skipped_helper',
          detail: `Non-room QA helper/library changed: ${rel}`,
          file: rel,
        });
      } else {
        changedPageRooms.add(stem);
      }
    } else {
      // Fail-safe: nested or non-.cjs web/tests/client/* or web/qa/* files escalate cleanly.
      needClientFull = true;
      needBaseRooms = true;
      result.escalationReasons.push({
        code: 'web_unmapped_file',
        detail: `Unhandled web test/QA file changed; escalating to full web suite: ${rel}`,
        file: rel,
      });
    }
  }

  // Only scan the web graph if we have source files, helper files, or shared QA files to trace.
  if (!needClientFull && (changedSrcFiles.size > 0 || changedHelpers.size > 0)) {
    const srcAbsFiles = walkFiles(srcRoot, (f) => /\.(?:ts|tsx|js|jsx|mjs|cjs|json|css)$/.test(f));
    const srcRelSet = new Set(srcAbsFiles.map((f) => toPosix(path.relative(repoRoot, f))));
    const reverseSrc = new Map(); // targetRel -> Set<importerRel>
    for (const r of srcRelSet) reverseSrc.set(r, new Set());

    for (const abs of srcAbsFiles) {
      const importerRel = toPosix(path.relative(repoRoot, abs));
      const content = stripComments(readTextSafe(abs));
      for (const spec of extractWebSpecifiers(content)) {
        if (!spec.startsWith('./') && !spec.startsWith('../') && !spec.startsWith('/src/')) continue;
        let candidate;
        if (spec.startsWith('/src/')) {
          candidate = `web${spec}`;
        } else {
          candidate = toPosix(path.relative(repoRoot, path.resolve(path.dirname(abs), spec)));
        }
        const resolved = resolveWithExts(candidate, WEB_SOURCE_EXTS, srcRelSet);
        if (resolved && resolved !== importerRel) {
          reverseSrc.get(resolved).add(importerRel);
        }
      }
    }

    // Per-file BFS transitive reverse imports across web/src/**, stopping at app-wide shell/lazy
    // barriers so editing one leaf component does not pull in unrelated tests via AppShell/main.tsx.
    const computeImpactedNoExt = (startRel) => {
      const impacted = new Set([startRel]);
      const q = reverseSrc.has(startRel) ? [startRel] : [];
      while (q.length > 0) {
        const curr = q.shift();
        const importers = reverseSrc.get(curr);
        if (!importers) continue;
        for (const imp of importers) {
          if (WEB_PROPAGATION_BARRIERS.has(imp) && !changedSrcFiles.has(imp)) continue;
          if (!impacted.has(imp)) {
            impacted.add(imp);
            q.push(imp);
          }
        }
      }
      const noExt = new Set();
      for (const rel of impacted) {
        noExt.add(rel);
        noExt.add(rel.replace(/\.[^.]+$/, ''));
        if (/\/index\.[^.]+$/.test(rel)) {
          noExt.add(rel.replace(/\/index\.[^.]+$/, ''));
        }
      }
      return noExt;
    };

    const buildTokenRegexes = (rel) => {
      const regexes = [];
      const seen = new Set();
      const base = path.posix.basename(rel);
      const stem = base.replace(/\.[^.]+$/, '');
      if (stem.length >= 4 && !seen.has(base)) {
        seen.add(base);
        regexes.push(new RegExp(`['"/]${escapeRegExp(base)}['"]`));
      }
      if (stem.length >= 4 && !GENERIC_TOKENS.has(stem.toLowerCase()) && !seen.has(stem)) {
        seen.add(stem);
        regexes.push(new RegExp(`\\b${escapeRegExp(stem)}\\b`));
      }
      return regexes;
    };

    // Inspect client test helpers for transitive helper -> test mapping (comments stripped)
    const clientAbsFiles = walkFiles(clientTestDir, (f) => f.endsWith('.cjs'));
    const helperImporters = new Map(); // helperRel -> Set<fileRel>
    const clientContentMap = new Map();
    const clientRelSet = new Set();

    for (const abs of clientAbsFiles) {
      const rel = toPosix(path.relative(repoRoot, abs));
      clientRelSet.add(rel);
      const content = stripComments(readTextSafe(abs));
      clientContentMap.set(rel, content);
      if (!helperImporters.has(rel)) helperImporters.set(rel, new Set());
    }

    for (const [rel, content] of clientContentMap.entries()) {
      const absDir = path.dirname(path.join(repoRoot, rel));
      for (const spec of extractWebSpecifiers(content)) {
        if (!spec.startsWith('./') && !spec.startsWith('../')) continue;
        const cand = toPosix(path.relative(repoRoot, path.resolve(absDir, spec)));
        const resolved = resolveWithExts(cand, ['.cjs', '.js'], clientRelSet);
        if (resolved && resolved !== rel) {
          if (!helperImporters.has(resolved)) helperImporters.set(resolved, new Set());
          helperImporters.get(resolved).add(rel);
        }
      }
    }

    const helperTestsCache = new Map();
    const testsForHelper = (helperRel) => {
      if (helperTestsCache.has(helperRel)) return helperTestsCache.get(helperRel);
      const found = new Set();
      const seenH = new Set([helperRel]);
      const hq = [helperRel];
      while (hq.length > 0) {
        const h = hq.shift();
        const imps = helperImporters.get(h);
        if (!imps) continue;
        for (const imp of imps) {
          if (imp.endsWith('.test.cjs')) {
            found.add(imp);
          } else if (!seenH.has(imp)) {
            seenH.add(imp);
            hq.push(imp);
          }
        }
      }
      helperTestsCache.set(helperRel, found);
      return found;
    };

    // Pre-parse client file src refs once so per-file matching stays fast
    const clientRefsMap = new Map();
    for (const [rel, content] of clientContentMap.entries()) {
      clientRefsMap.set(rel, extractWebSrcPathRefs(content));
    }

    // Trace each changed helper independently so an unmatched helper never hides behind a matched one
    const unmatchedHelpers = [];
    for (const h of changedHelpers) {
      const tests = testsForHelper(h);
      if (tests.size === 0) {
        unmatchedHelpers.push(h);
      } else {
        for (const t of tests) directTests.add(t);
      }
    }

    // Pre-read runnable QA rooms once
    const qaRoomEntries = [];
    if (changedSrcFiles.size > 0) {
      const qaFiles = walkFiles(qaDir, (f) => /^v2-.+\.cjs$/.test(path.basename(f)));
      for (const abs of qaFiles) {
        const base = path.basename(abs, '.cjs');
        if (skippedQaRooms.has(base)) continue;
        qaRoomEntries.push({ base, target: `${base}\n${readTextSafe(abs)}` });
      }
    }

    // Trace each changed web source file independently so an unmatched file never hides behind a matched one
    const unmatchedSrcFiles = [];
    for (const srcRel of changedSrcFiles) {
      const impactedNoExt = computeImpactedNoExt(srcRel);
      const tokenRegexes = buildTokenRegexes(srcRel);
      let fileMatches = 0;

      for (const [rel, content] of clientContentMap.entries()) {
        let hits = false;
        for (const r of clientRefsMap.get(rel)) {
          const noExt = r.replace(/\.[^.]+$/, '');
          if (impactedNoExt.has(r) || impactedNoExt.has(noExt)) {
            hits = true;
            break;
          }
        }
        if (!hits) {
          for (const rx of tokenRegexes) {
            if (rx.test(content)) {
              hits = true;
              break;
            }
          }
        }
        if (!hits) continue;
        if (rel.endsWith('.test.cjs')) {
          directTests.add(rel);
          fileMatches++;
        } else {
          const tests = testsForHelper(rel);
          for (const t of tests) {
            directTests.add(t);
            fileMatches++;
          }
        }
      }

      const stem = path.posix.basename(srcRel).replace(/\.[^.]+$/, '');
      const kebab = stem.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase();
      const qaTokenRes = [];
      const seenQa = new Set();
      for (const tok of [stem, kebab]) {
        if (tok.length >= 4 && !GENERIC_TOKENS.has(tok.toLowerCase()) && !seenQa.has(tok)) {
          seenQa.add(tok);
          qaTokenRes.push(new RegExp(`\\b${escapeRegExp(tok)}\\b`, 'i'));
        }
      }
      if (qaTokenRes.length > 0) {
        for (const entry of qaRoomEntries) {
          for (const rx of qaTokenRes) {
            if (rx.test(entry.target)) {
              changedPageRooms.add(entry.base);
              fileMatches++;
              break;
            }
          }
        }
      }

      if (fileMatches === 0) {
        unmatchedSrcFiles.push(srcRel);
      }
    }

    // Escalate if ANY individual changed helper or production source file matched nothing (fail-safe)
    if (unmatchedHelpers.length > 0) {
      needClientFull = true;
      result.escalationReasons.push({
        code: 'web_helper_unmatched',
        detail: `Changed web test helper had no traced test importers: ${unmatchedHelpers.join(', ')}`,
      });
    }
    if (unmatchedSrcFiles.length > 0) {
      needClientFull = true;
      needBaseRooms = true;
      result.escalationReasons.push({
        code: 'web_source_unmatched',
        detail: `Changed web source had no traced tests/rooms; escalating to full web suite: ${unmatchedSrcFiles.join(', ')}`,
      });
    }
  }

  // Shared QA harness files trace to runnable v2-*.cjs referencing them (or base 4 rooms if referenced by stub/none)
  if (changedSharedQa.size > 0) {
    const qaFiles = walkFiles(qaDir, (f) => /^v2-.+\.cjs$/.test(path.basename(f)));
    let hits = 0;
    for (const sharedRel of changedSharedQa) {
      const sharedBase = path.posix.basename(sharedRel, '.cjs');
      const rx = new RegExp(`\\b${escapeRegExp(sharedBase)}(?:\\.cjs)?\\b`);
      for (const abs of qaFiles) {
        const room = path.basename(abs, '.cjs');
        if (rx.test(readTextSafe(abs))) {
          if (skippedQaRooms.has(room)) {
            needBaseRooms = true;
          } else {
            changedPageRooms.add(room);
            hits++;
          }
        }
      }
    }
    if (hits === 0) needBaseRooms = true;
  }

  if (directTests.size > CLIENT_TEST_ESCALATION_THRESHOLD) {
    needClientFull = true;
    needBaseRooms = true;
    result.escalationReasons.push({
      code: 'web_threshold_exceeded',
      detail: `Matched ${directTests.size} client tests (> ${CLIENT_TEST_ESCALATION_THRESHOLD}); escalating to full web:client`,
    });
  }

  if (needClientFull) {
    result.clientFull = true;
    result.clientTests = [];
  } else {
    result.clientTests = Array.from(directTests).sort();
  }

  if (needBaseRooms) {
    for (const room of BASE_PAGE_ROOMS) changedPageRooms.add(room);
  }
  result.pageRooms = Array.from(changedPageRooms).sort();

  return result;
}

// ---------- Core Node server require graph ----------

function extractRequires(source) {
  const specs = new Set();
  const re = /\brequire\s*\(\s*['"]([^'"]+)['"]\s*\)/g;
  let m;
  while ((m = re.exec(source)) !== null) {
    specs.add(m[1]);
  }
  return Array.from(specs);
}

function isCoreEntry(relPath) {
  const base = path.posix.basename(relPath);
  if (CORE_ENTRY_BASENAMES.has(base)) return true;
  const stem = base.replace(/\.[^.]+$/, '').toLowerCase();
  return CORE_ENTRY_PREFIXES.some((p) => stem.startsWith(p));
}

function isCoreServerTest(relPath) {
  return (
    /^core\/server\/(?:.+\/)?[^/]+\.test\.cjs$/.test(relPath) ||
    /^core\/tests\/server\/[^/]+\.test\.cjs$/.test(relPath)
  );
}

function analyzeCore(repoRoot, coreChangedFiles) {
  const result = {
    serverTests: [],
    serverFull: false,
    escalationReasons: [],
  };

  if (coreChangedFiles.length === 0) return result;

  const selectedTests = new Set();
  const changedSources = new Set();
  let needServerFull = false;

  for (const rel of coreChangedFiles) {
    if (isCoreServerTest(rel)) {
      selectedTests.add(rel);
      continue;
    }
    if (/^core\/server\/.+\.cjs$/.test(rel) || /^core\/tests\/server\/.+\.cjs$/.test(rel)) {
      changedSources.add(rel);
      if (/^core\/server\//.test(rel) && isCoreEntry(rel)) {
        needServerFull = true;
        result.escalationReasons.push({
          code: 'core_entry',
          detail: `Core server entry module changed: ${rel}`,
          file: rel,
        });
      }
    } else {
      // Fail-safe: non-.cjs data/JSON/oracle files under core/server or core/tests/server escalate to full core:server.
      needServerFull = true;
      result.escalationReasons.push({
        code: 'core_unmapped_file',
        detail: `Unhandled core file changed; escalating to full core:server: ${rel}`,
        file: rel,
      });
    }
  }

  if (!needServerFull && changedSources.size > 0) {
    const serverAbs = walkFiles(path.join(repoRoot, 'core', 'server'), (f) => f.endsWith('.cjs') || f.endsWith('.js'));
    const testsAbs = walkFiles(path.join(repoRoot, 'core', 'tests', 'server'), (f) => f.endsWith('.cjs') || f.endsWith('.js'));
    const allAbs = serverAbs.concat(testsAbs);
    const allRelSet = new Set(allAbs.map((f) => toPosix(path.relative(repoRoot, f))));
    const reverse = new Map();
    for (const r of allRelSet) reverse.set(r, new Set());

    for (const abs of allAbs) {
      const impRel = toPosix(path.relative(repoRoot, abs));
      const content = stripComments(readTextSafe(abs));
      for (const spec of extractRequires(content)) {
        if (!spec.startsWith('./') && !spec.startsWith('../')) continue;
        const cand = toPosix(path.relative(repoRoot, path.resolve(path.dirname(abs), spec)));
        const resolved = resolveWithExts(cand, CORE_SOURCE_EXTS, allRelSet);
        if (resolved && resolved !== impRel) {
          reverse.get(resolved).add(impRel);
        }
      }
    }

    // Per-file BFS transitive reverse require importers, stopping at core app entry barriers
    // so editing one module does not pull in unrelated tests via index.cjs, while ensuring an
    // unmatched module never hides behind a matched one in a multi-file diff.
    const unmatchedSources = [];
    for (const srcRel of changedSources) {
      const impacted = new Set([srcRel]);
      const queue = reverse.has(srcRel) ? [srcRel] : [];
      const fileTests = new Set();
      const directSibling = srcRel.replace(/\.cjs$/, '.test.cjs');
      if (allRelSet.has(directSibling)) fileTests.add(directSibling);

      while (queue.length > 0) {
        const curr = queue.shift();
        const imps = reverse.get(curr);
        if (!imps) continue;
        for (const imp of imps) {
          if (isCoreServerTest(imp)) {
            fileTests.add(imp);
            continue;
          }
          if (CORE_PROPAGATION_BARRIERS.has(imp) && !changedSources.has(imp)) continue;
          if (!impacted.has(imp)) {
            impacted.add(imp);
            queue.push(imp);
            const sibling = imp.replace(/\.cjs$/, '.test.cjs');
            if (allRelSet.has(sibling)) fileTests.add(sibling);
          }
        }
      }

      if (fileTests.size === 0) {
        unmatchedSources.push(srcRel);
      } else {
        for (const t of fileTests) selectedTests.add(t);
      }
    }

    if (unmatchedSources.length > 0) {
      needServerFull = true;
      result.escalationReasons.push({
        code: 'core_source_unmatched',
        detail: `Changed core source had no traced tests; escalating to full core:server: ${unmatchedSources.join(', ')}`,
      });
    }
  }

  if (selectedTests.size > SERVER_TEST_ESCALATION_THRESHOLD) {
    needServerFull = true;
    result.escalationReasons.push({
      code: 'core_threshold_exceeded',
      detail: `Matched ${selectedTests.size} server tests (> ${SERVER_TEST_ESCALATION_THRESHOLD}); escalating to full core:server`,
    });
  }

  if (needServerFull) {
    result.serverFull = true;
    result.serverTests = [];
  } else {
    result.serverTests = Array.from(selectedTests).sort();
  }

  return result;
}

// ---------- Command generation ----------

function buildCommands(selection) {
  const cmds = [];
  if (selection.fullRun) {
    cmds.push('cd web && npm run typecheck');
    cmds.push('cd web && npm run test:client');
    cmds.push('cd web && npm run build && node qa/run.cjs');
    cmds.push('cd core && node --require ./tests/hermetic-network.cjs --test --test-concurrency=1 --test-timeout=120000 server/*.test.cjs server/routes/*.test.cjs server/decision/*.test.cjs tests/server/*.test.cjs');
    cmds.push('cd rs && cargo nextest run --workspace --locked');
    for (const svc of selection.services) {
      cmds.push(`# Run service tests for services/${svc}`);
    }
    return cmds;
  }

  if (selection.web.typecheck) {
    cmds.push('cd web && npm run typecheck');
  }
  if (selection.web.clientFull) {
    cmds.push('cd web && npm run test:client');
  } else if (selection.web.clientTests.length > 0) {
    const rel = selection.web.clientTests.map((f) => f.replace(/^web\//, ''));
    cmds.push(`cd web && node --require ./tests/hermetic-network.cjs --test --test-timeout=120000 ${rel.join(' ')}`);
  }
  if (selection.web.pageRooms.length > 0) {
    cmds.push(`cd web && npm run build && node qa/run.cjs ${selection.web.pageRooms.join(' ')}`);
  }

  if (selection.core.serverFull) {
    cmds.push('cd core && node --require ./tests/hermetic-network.cjs --test --test-concurrency=1 --test-timeout=120000 server/*.test.cjs server/routes/*.test.cjs server/decision/*.test.cjs tests/server/*.test.cjs');
  } else if (selection.core.serverTests.length > 0) {
    const rel = selection.core.serverTests.map((f) => f.replace(/^core\//, ''));
    cmds.push(`cd core && node --require ./tests/hermetic-network.cjs --test --test-concurrency=1 --test-timeout=120000 ${rel.join(' ')}`);
  }

  if (selection.rust.workspaceFull) {
    cmds.push('cd rs && cargo nextest run --workspace --locked');
  } else if (selection.rust.packages.length > 0) {
    const flags = selection.rust.packages.map((p) => `-p ${p}`).join(' ');
    cmds.push(`cd rs && cargo nextest run --locked ${flags}`);
  }

  for (const svc of selection.services) {
    cmds.push(`# Run service tests for services/${svc}`);
  }

  return cmds;
}

function makeFullRunResult(mode, changedFiles, fullRunReasons) {
  const result = {
    mode,
    reason: 'full_run',
    changedFiles,
    fullRun: true,
    fullRunReasons,
    escalationReasons: [],
    web: {
      typecheck: true,
      clientTests: [],
      clientFull: true,
      pageRooms: Array.from(BASE_PAGE_ROOMS),
    },
    core: {
      serverTests: [],
      serverFull: true,
    },
    rust: {
      packages: [],
      workspaceFull: true,
    },
    services: Array.from(KNOWN_SERVICES),
    commands: [],
  };
  result.commands = buildCommands(result);
  return result;
}

// ---------- Main selection entry point ----------

function selectAffectedTests(options) {
  const repoRoot = path.resolve(options.repoRoot || process.cwd());
  const mode = options.mode || 'working';
  if (mode !== 'working' && mode !== 'release') {
    throw new Error(`Invalid mode "${mode}" (expected "working" or "release")`);
  }

  const changedFiles = Array.from(new Set((options.files || []).map(toPosix).filter(Boolean))).sort();

  // Release mode ALWAYS forces full run, even for an empty diff.
  if (mode === 'release') {
    return makeFullRunResult(mode, changedFiles, [
      { code: 'mode_release', detail: 'Release mode never narrows test selection' },
    ]);
  }

  if (changedFiles.length === 0) {
    return {
      mode,
      reason: 'no_changes',
      changedFiles: [],
      fullRun: false,
      fullRunReasons: [],
      escalationReasons: [],
      web: { typecheck: false, clientTests: [], clientFull: false, pageRooms: [] },
      core: { serverTests: [], serverFull: false },
      rust: { packages: [], workspaceFull: false },
      services: [],
      commands: [],
    };
  }

  const fullRunReasons = [];
  const webFiles = [];
  const coreFiles = [];
  const rustSeedCrates = new Set();
  const servicesSet = new Set();
  const escalationReasons = [];
  let rustGraph = null;
  const getRustGraph = () => {
    if (!rustGraph) rustGraph = buildRustGraph(repoRoot);
    return rustGraph;
  };

  let forceCoreFull = false;

  for (const rel of changedFiles) {
    const trigger = matchFullRunTrigger(rel);
    if (trigger) {
      fullRunReasons.push(trigger);
      continue;
    }

    if (/^web\/(?:src|tests\/client|qa|scripts)\//.test(rel)) {
      webFiles.push(rel);
      continue;
    }

    if (/^core\/(?:server|tests\/server)\//.test(rel)) {
      coreFiles.push(rel);
      continue;
    }

    const rsMatch = rel.match(/^rs\/(crates|bins)\/([^/]+)\//);
    if (rsMatch) {
      const memberRelDir = `rs/${rsMatch[1]}/${rsMatch[2]}`;
      const graph = getRustGraph();
      const pkg = graph.dirToPkg.get(path.resolve(repoRoot, memberRelDir));
      if (!pkg) {
        fullRunReasons.push({
          code: 'unmapped_rust_member',
          detail: `Rust member has no readable Cargo.toml: ${memberRelDir}`,
          file: rel,
        });
      } else {
        rustSeedCrates.add(pkg);
      }
      continue;
    }

    if (/^rs\/tools\/replay\//.test(rel)) {
      const graph = getRustGraph();
      const pkg = graph.dirToPkg.get(path.resolve(repoRoot, 'rs/tools/replay'));
      if (!pkg) {
        fullRunReasons.push({
          code: 'unmapped_rust_member',
          detail: 'Rust member rs/tools/replay has no readable Cargo.toml',
          file: rel,
        });
      } else {
        rustSeedCrates.add(pkg);
      }
      continue;
    }

    const svcMatch = rel.match(/^services\/([^/]+)\//);
    if (svcMatch && KNOWN_SERVICES.includes(svcMatch[1])) {
      const svc = svcMatch[1];
      servicesSet.add(svc);
      if (svc === 'diary') {
        forceCoreFull = true;
        escalationReasons.push({
          code: 'service_diary',
          detail: `Diary service change forces diary + full core server suite: ${rel}`,
          file: rel,
        });
      } else if (svc === 'model-manager') {
        const graph = getRustGraph();
        for (const crate of MODEL_MANAGER_CRATES) {
          if (graph.pkgToInfo.has(crate)) {
            rustSeedCrates.add(crate);
          }
        }
      }
      continue;
    }

    // Fail safe on any unknown or unmapped path.
    fullRunReasons.push({
      code: 'unmapped_path',
      detail: `Unknown or unmapped file path: ${rel}`,
      file: rel,
    });
  }

  if (fullRunReasons.length > 0) {
    return makeFullRunResult(mode, changedFiles, fullRunReasons);
  }

  const web = analyzeWeb(repoRoot, webFiles);
  escalationReasons.push(...web.escalationReasons);

  const core = analyzeCore(repoRoot, coreFiles);
  escalationReasons.push(...core.escalationReasons);
  if (forceCoreFull) {
    core.serverFull = true;
    core.serverTests = [];
  }

  let rustPackages = [];
  if (rustSeedCrates.size > 0) {
    const graph = getRustGraph();
    rustPackages = expandRustReverseDeps(rustSeedCrates, graph.reverseDeps);
  }

  const result = {
    mode,
    reason: 'targeted',
    changedFiles,
    fullRun: false,
    fullRunReasons: [],
    escalationReasons,
    web: {
      typecheck: web.typecheck,
      clientTests: web.clientTests,
      clientFull: web.clientFull,
      pageRooms: web.pageRooms,
    },
    core: {
      serverTests: core.serverTests,
      serverFull: core.serverFull,
    },
    rust: {
      packages: rustPackages,
      workspaceFull: false,
    },
    services: Array.from(servicesSet).sort(),
    commands: [],
  };
  result.commands = buildCommands(result);
  return result;
}

// ---------- CLI ----------

function getGitChangedFiles(repoRoot, base, head) {
  const refRange = `${base}...${head || 'HEAD'}`;
  const out = execFileSync('git', ['diff', '--name-only', refRange], {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  return out.split(/\r?\n/).map(toPosix).filter(Boolean);
}

function parseArgs(argv) {
  const opts = {
    base: null,
    head: 'HEAD',
    files: null,
    json: false,
    mode: 'working',
    repoRoot: path.resolve(__dirname, '..', '..'),
    help: false,
  };

  let i = 0;
  const needVal = (flag) => {
    const val = argv[++i];
    if (val === undefined || val.startsWith('-')) {
      throw new Error(`Missing value for ${flag}`);
    }
    return val;
  };
  for (; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') {
      opts.help = true;
    } else if (arg === '--json') {
      opts.json = true;
    } else if (arg === '--base') {
      opts.base = needVal('--base');
    } else if (arg === '--head') {
      opts.head = needVal('--head');
    } else if (arg === '--mode') {
      opts.mode = needVal('--mode');
    } else if (arg === '--repo') {
      opts.repoRoot = path.resolve(needVal('--repo'));
    } else if (arg === '--files') {
      const raw = needVal('--files');
      const parts = raw.split(',').map((s) => s.trim()).filter(Boolean);
      opts.files = (opts.files || []).concat(parts);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function formatHuman(res) {
  const lines = [];
  lines.push(`affected-tests (${res.mode}): ${res.fullRun ? 'FULL RUN' : res.reason.toUpperCase()}`);
  lines.push(`changed files: ${res.changedFiles.length}`);

  if (res.fullRunReasons.length > 0) {
    lines.push('full-run triggers:');
    for (const r of res.fullRunReasons) {
      lines.push(`  - [${r.code}] ${r.detail}`);
    }
  }
  if (res.escalationReasons.length > 0) {
    lines.push('subsystem escalations:');
    for (const r of res.escalationReasons) {
      lines.push(`  - [${r.code}] ${r.detail}`);
    }
  }

  if (res.reason !== 'no_changes') {
    lines.push(`web: typecheck=${res.web.typecheck}, clientFull=${res.web.clientFull}, clientTests=${res.web.clientTests.length}, pageRooms=${res.web.pageRooms.join(',') || '(none)'}`);
    lines.push(`core: serverFull=${res.core.serverFull}, serverTests=${res.core.serverTests.length}`);
    lines.push(`rust: workspaceFull=${res.rust.workspaceFull}, packages=${res.rust.packages.length ? res.rust.packages.join(',') : '(none)'}`);
    lines.push(`services: ${res.services.length ? res.services.join(',') : '(none)'}`);
  }

  if (res.commands.length > 0) {
    lines.push('commands:');
    for (const cmd of res.commands) {
      lines.push(`  ${cmd}`);
    }
  }
  return lines.join('\n');
}

function main(argv = process.argv.slice(2)) {
  const opts = parseArgs(argv);
  if (opts.help) {
    console.log('Usage: node tools/affected-tests/select.cjs --base <ref> [--head <ref>] [--files p1,p2,...] [--json] [--mode working|release] [--repo <dir>]');
    return 0;
  }
  if (!opts.files && !opts.base && opts.mode !== 'release') {
    throw new Error('Provide --base <ref> or --files <p1,p2,...> (or --mode release)');
  }
  const files = opts.files !== null
    ? opts.files
    : (opts.base ? getGitChangedFiles(opts.repoRoot, opts.base, opts.head) : []);
  const result = selectAffectedTests({ repoRoot: opts.repoRoot, mode: opts.mode, files });
  if (opts.json) {
    console.log(JSON.stringify(result, null, 2));
  } else {
    console.log(formatHuman(result));
  }
  return 0;
}

if (require.main === module) {
  try {
    process.exit(main());
  } catch (err) {
    console.error(`affected-tests: ${err.message}`);
    process.exit(2);
  }
}

module.exports = {
  selectAffectedTests,
  buildRustGraph,
  expandRustReverseDeps,
  parseCargoToml,
  matchFullRunTrigger,
  matchSensitivePattern,
  formatHuman,
  BASE_PAGE_ROOMS,
  KNOWN_SERVICES,
  MODEL_MANAGER_CRATES,
  CLIENT_TEST_ESCALATION_THRESHOLD,
  SERVER_TEST_ESCALATION_THRESHOLD,
  EXACT_FULL_RUN_FILES,
  FULL_RUN_PATTERNS,
  SENSITIVE_PATTERNS,
};
