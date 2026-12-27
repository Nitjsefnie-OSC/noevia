#!/usr/bin/env node
// Wraps `vite build` so extra CLI args (e.g. `--outDir`) reach vite, and then
// stamps the icon/manifest cache-busting query in whatever directory vite
// actually wrote to. `npm run build -- --outDir X` appends its extra args to
// the end of the whole npm script line, not just the first command in it, so
// a plain `vite build && node scripts/stamp-icons.cjs` script would hand
// `--outDir X` to stamp-icons instead of to vite.
//
// Also resolves STAMP_VERSION once, here, and pins it into the environment
// of both child processes — vite (which bakes it into __NOEVIA_BUILD__ via
// the `define` in vite.v2.config.ts) and stamp-icons (which writes it into
// dist/version.json and the icon/manifest query strings) — so they always
// agree. The image build sets STAMP_VERSION from the release version
// (the SHA compose.yaml threads through as a build arg); a local
// `npm run build` with nothing set falls back to package.json's version plus
// a build timestamp, so two local builds a minute apart still get different
// version.json contents instead of silently matching each other.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');
const pkg = require('../package.json');

const args = process.argv.slice(2);
const outDirFlagIndex = args.indexOf('--outDir');
const outDir = outDirFlagIndex !== -1 && args[outDirFlagIndex + 1]
  ? path.resolve(args[outDirFlagIndex + 1])
  : path.join(__dirname, '..', 'dist');

const incoming = process.env.STAMP_VERSION;
// "dev" is compose.yaml's own default for the release version when nothing is
// exported; treat it the same as unset rather than
// stamping the literal string "dev" on every local/default build.
const version = incoming && incoming !== 'dev' ? incoming : `${pkg.version}+${Date.now().toString(36)}`;
const childEnv = { ...process.env, STAMP_VERSION: version };

// The web client is src/v2 only (the classic client was removed). vite.v2.config.ts empties outDir, so no
// stale file from an older build survives, and writes ui-v2.html plus v2-assets/ and a copy of public/.
const vite = spawnSync(process.execPath, [
  path.join(__dirname, '..', 'node_modules', 'vite', 'bin', 'vite.js'),
  'build', '--configLoader', 'runner', '--config', path.join(__dirname, '..', 'vite.v2.config.ts'), ...args,
], { stdio: 'inherit', env: childEnv });
if (vite.status !== 0) process.exit(vite.status || 1);

// "/" must serve the app with no server change: the same page is also written as index.html (a server that
// falls back to dist/index.html for "/" then serves v2; /ui-v2.html keeps working for old links and the install).
const page = path.join(outDir, 'ui-v2.html');
if (!fs.existsSync(page)) { console.error(`build: ${page} was not written`); process.exit(1); }

// The scripts that run before the first paint: under a name made of their content, beside the other hashed files. A browser that still keeps the ones of the
// last release then never runs them with the new app. How long it keeps any of them is the server's word. The plain ones stay for pages from before.
let html = fs.readFileSync(page, 'utf8');
for (const name of ['v2-boot', 'layout-mode', 'viewport']) {
  const body = fs.readFileSync(path.join(outDir, `${name}.js`));
  const kept = `/v2-assets/${name}-${crypto.createHash('sha256').update(body).digest('hex').slice(0, 10)}.js`;
  const before = html;
  html = html.replace(new RegExp(`(<script[^>]* src=")/${name}\\.js(\\?[^"]*)?"`), (_all, start) => `${start}${kept}"`);
  if (html === before) { console.error(`build: ${name}.js is not in the page`); process.exit(1); }
  fs.writeFileSync(path.join(outDir, kept), body);
}
fs.writeFileSync(page, html);
fs.copyFileSync(page, path.join(outDir, 'index.html'));

// The addresses the icons had before they moved under v2-assets/logo/planet/, for apps installed back then.
const logo = path.join(outDir, 'v2-assets', 'logo', 'planet');
for (const [from, to] of [['icon.svg', 'icon.svg'], ['icon-192.png', 'icon-192.png'], ['icon-512.png', 'icon-512.png'], ['icon-maskable-512.png', 'icon-maskable-512.png'],
  ['icon.svg', 'icon-maskable.svg'], ['icon-180.png', 'apple-touch-icon.png'], ['tab-32.png', 'favicon-32.png'], ['manifest.webmanifest', 'manifest.webmanifest']]) fs.copyFileSync(path.join(logo, from), path.join(outDir, to));

const stamp = spawnSync(process.execPath, [path.join(__dirname, 'stamp-icons.cjs'), outDir], { stdio: 'inherit', env: childEnv });
process.exit(stamp.status || 0);
