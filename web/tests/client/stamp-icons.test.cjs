const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { spawnSync } = require('node:child_process');

const root = path.join(__dirname, '../..');
const pkgVersion = require('../../package.json').version;

// These tests assert against a specific stamped version, so they must not be
// at the mercy of whatever STAMP_VERSION happens to be set in the ambient
// environment (issue #317: the Docker build sets STAMP_VERSION to the
// release SHA for the real `npm run build`/`node --test` step, which broke
// every test here that assumed the STAMP_VERSION-less fallback). Each spawn
// below passes its own explicit env, deleting any inherited STAMP_VERSION
// unless a test means to exercise the override.
function envWithout(extra) {
  const env = { ...process.env };
  delete env.STAMP_VERSION;
  return { ...env, ...extra };
}

function fixtureDist() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'stamp-icons-'));
  fs.writeFileSync(path.join(dir, 'index.html'), [
    '<!doctype html><html><head>',
    '<link rel="icon" href="/v2-assets/logo/planet/tab.svg" type="image/svg+xml" />',
    '<link rel="apple-touch-icon" href="/v2-assets/logo/planet/icon-180.png" />',
    '<link rel="manifest" href="/v2-assets/logo/planet/manifest.webmanifest" />',
    '<script src="/v2-boot.js"></script>',
    '</head><body></body></html>',
  ].join('\n'));
  for (const style of ['planet', 'phases']) {
    fs.mkdirSync(path.join(dir, 'v2-assets', 'logo', style), { recursive: true });
    fs.writeFileSync(path.join(dir, 'v2-assets', 'logo', style, 'manifest.webmanifest'), JSON.stringify({
      name: 'noevia', start_url: '/', icons: ['icon.svg', 'icon-180.png', 'icon-192.png', 'icon-512.png'].map((f) => ({ src: `/v2-assets/logo/${style}/${f}` })),
    }));
  }
  return dir;
}

test('stamps a version query onto every icon/manifest URL, leaving other filenames alone', () => {
  const dir = fixtureDist();
  const run = spawnSync(process.execPath, [path.join(root, 'scripts', 'stamp-icons.cjs'), dir], { encoding: 'utf8', env: envWithout() });
  assert.equal(run.status, 0, run.stderr);

  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  for (const f of ['tab.svg', 'icon-180.png', 'manifest.webmanifest']) assert.ok(html.includes(`href="/v2-assets/logo/planet/${f}?v=${pkgVersion}"`), f);
  assert.match(html, /src="\/v2-boot\.js"/, 'not a logo file: untouched');
  for (const style of ['planet', 'phases']) {
    const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'v2-assets', 'logo', style, 'manifest.webmanifest'), 'utf8'));
    assert.equal(manifest.start_url, '/');
    for (const icon of manifest.icons) assert.match(icon.src, new RegExp(`^/v2-assets/logo/${style}/[\\w.-]+\\?v=${pkgVersion}$`));
  }

  fs.rmSync(dir, { recursive: true, force: true });
});

test('writes version.json with the same version used to stamp the URLs', () => {
  const dir = fixtureDist();
  spawnSync(process.execPath, [path.join(root, 'scripts', 'stamp-icons.cjs'), dir], { env: envWithout() });
  const version = JSON.parse(fs.readFileSync(path.join(dir, 'version.json'), 'utf8'));
  assert.equal(version.version, pkgVersion);
  fs.rmSync(dir, { recursive: true, force: true });
});

test('is idempotent: running twice does not double-stamp the query string', () => {
  const dir = fixtureDist();
  const script = path.join(root, 'scripts', 'stamp-icons.cjs');
  const env = envWithout();
  spawnSync(process.execPath, [script, dir], { env });
  spawnSync(process.execPath, [script, dir], { env });
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  assert.equal((html.match(/\?v=/g) || []).length, 3); // tab icon, home-screen icon and manifest, once each
  fs.rmSync(dir, { recursive: true, force: true });
});

test('honours STAMP_VERSION as an override', () => {
  const dir = fixtureDist();
  const run = spawnSync(process.execPath, [path.join(root, 'scripts', 'stamp-icons.cjs'), dir], {
    encoding: 'utf8', env: envWithout({ STAMP_VERSION: '20a24c2' }),
  });
  assert.equal(run.status, 0, run.stderr);
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  assert.match(html, /href="\/v2-assets\/logo\/planet\/tab\.svg\?v=20a24c2"/);
  fs.rmSync(dir, { recursive: true, force: true });
});
