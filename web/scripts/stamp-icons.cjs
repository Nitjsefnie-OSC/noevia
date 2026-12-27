#!/usr/bin/env node
// Appends a cache-busting `?v=<version>` query to every icon/manifest URL in
// the built dist, so a release always ships a fresh favicon and manifest
// icons even though Cloudflare (and browsers) cache them by extension for
// hours, and the logo folders' filenames never change on their own. See issue #311: after 20a24c2 shipped
// the new leaf mark, the JS bundle updated immediately (hashed filename) but
// the favicon stayed cached because its URL never changed.
//
// The version comes from package.json ("version"), bumped on every release
// that touches the icon files; deploy tooling that wants stronger uniqueness
// can override it with STAMP_VERSION (e.g. the release git SHA).
'use strict';
const fs = require('node:fs');
const path = require('node:path');

const pkg = require('../package.json');
const version = process.env.STAMP_VERSION || pkg.version;
const distDir = process.argv[2] || path.join(__dirname, '..', 'dist');

// Everything in the logo folder (public/v2-assets/logo/planet/): icons, tab icon, manifest.
const LOGO_URL = /(["'])(\/v2-assets\/logo\/[a-z]+\/[\w.-]+)\1/g;

// A bare address only (no query yet), so running it again changes nothing.
const stampUrls = (text) => text.replace(LOGO_URL, (_m, quote, url) => `${quote}${url}?v=${version}${quote}`);

function stampFile(relPath) {
  const filePath = path.join(distDir, relPath);
  if (!fs.existsSync(filePath)) return false;
  const before = fs.readFileSync(filePath, 'utf8');
  const after = stampUrls(before);
  if (after !== before) fs.writeFileSync(filePath, after);
  return after !== before;
}

// version.json: fetched at runtime with `cache: 'no-store'` by
// src/shared/stale-shell-guard.ts to detect a stale cached app shell (issue #311)
// regardless of any HTTP or platform cache on index.html/ui-v2.html/the JS bundle
// themselves. Must stay in sync with the __NOEVIA_BUILD__ define in
// vite.v2.config.ts, which uses the same STAMP_VERSION/package.json version.
function writeVersionJson() {
  fs.writeFileSync(path.join(distDir, 'version.json'), JSON.stringify({ version }) + '\n');
}

function main() {
  if (!fs.existsSync(distDir)) {
    console.error(`stamp-icons: dist dir not found at ${distDir}`);
    process.exit(1);
  }
  const changed = [];
  const logos = path.join(distDir, 'v2-assets', 'logo');
  const manifests = fs.existsSync(logos) ? fs.readdirSync(logos).map((style) => `v2-assets/logo/${style}/manifest.webmanifest`) : [];
  for (const rel of ['index.html', 'ui-v2.html', 'manifest.webmanifest', ...manifests]) {
    if (stampFile(rel)) changed.push(rel);
  }
  writeVersionJson();
  console.log(`stamp-icons: version=${version} stamped=${changed.join(', ') || '(none)'} wrote version.json`);
}

main();
