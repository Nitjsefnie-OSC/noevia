'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { Readable, Writable } = require('node:stream');
const { frontTurn } = require('../tests/server/front-chat-turn.cjs');
const test = require('node:test');
// #2191 round 2: POST /api/projects is the Rust front's; fixtures are written as its create leaves them.
const { createProjectAs } = require('../tests/server/front-projects.cjs');

const { listFiles, readTextFile, createFolder, isBrowsable, safeRelativePath } = require('./storage-client.cjs');

// ── pure helpers ─────────────────────────────────────────────────────────────

test('safeRelativePath rejects escapes and odd segments', () => {
  assert.equal(safeRelativePath('a/b.md'), 'a/b.md');
  assert.equal(safeRelativePath('/absolute.md'), '');
  assert.equal(safeRelativePath('../escape.md'), '');
  assert.equal(safeRelativePath('a/../../escape.md'), '');
  assert.equal(safeRelativePath('./ok.md'), ''); // strict: segments only come from our own listings
  assert.equal(safeRelativePath(''), '');
  assert.equal(safeRelativePath(null), '');
  assert.equal(safeRelativePath('a\0b.md'), ''); // #978: NUL is refused
});

test('isBrowsable covers remote kinds only', () => {
  assert.equal(isBrowsable({ kind: 'webdav' }), true);
  assert.equal(isBrowsable({ kind: 'nextcloud' }), true);
  assert.equal(isBrowsable({ kind: 's3' }), true);
  assert.equal(isBrowsable({ kind: 'local' }), false);
  assert.equal(isBrowsable(null), false);
});

// ── fake servers ─────────────────────────────────────────────────────────────

function startFakeDav() {
  // The connection root is a real directory now that browsing is no longer
  // prefixed with corpusRoot, so the fixture has to model it.
  const tree = {
    '': ['Cowork'],
    Cowork: ['Docs', '2026-09.md'],
    'Cowork/Docs': ['notes.md', 'huge.md', 'image.png'],
  };
  const bodies = {
    'Cowork/2026-09.md': 'month text',
    'Cowork/Docs/notes.md': '# notes\n\nremote knowledge',
    'Cowork/Docs/huge.md': 'x'.repeat(250_000),
    'Cowork/Docs/image.png': '\u0089PNG-data',
  };
  const listingStatuses = new Map();
  const server = http.createServer((req, res) => {
    const decoded = decodeURIComponent(req.url.split('?')[0]).replace(/\/+$/, '');
    const relative = decoded.replace(/^\/dav\/?/, '');
    if (req.method === 'PROPFIND') {
      if (listingStatuses.has(relative)) { res.writeHead(listingStatuses.get(relative)); res.end(); return; }
      if (relative === 'Unavailable') { res.writeHead(503); res.end(); return; }
      const children = tree[relative] || [];
      const self = relative ? relative.split('/').pop() : 'root';
      const xml = children.map((name) => {
        const childPath = relative ? `${relative}/${name}` : name;
        const isDir = !!tree[childPath];
        const size = isDir ? '' : `<getcontentlength>${(bodies[childPath] || '').length}</getcontentlength>`;
        return `<d:response><d:href>/dav/${encodeURI(childPath)}${isDir ? '/' : ''}</d:href>` +
          `<d:propstat><d:prop><d:resourcetype>${isDir ? '<d:collection/>' : ''}</d:resourcetype>${size}</d:prop></d:propstat></d:response>`;
      }).join('');
      res.writeHead(207, { 'Content-Type': 'application/xml' });
      res.end(`<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">${xml}</d:multistatus>`);
      return;
    }
    if (req.method === 'GET') {
      const body = bodies[relative];
      if (body === undefined) { res.writeHead(404); res.end(); return; }
      res.writeHead(200, { 'Content-Length': Buffer.byteLength(body) });
      res.end(body);
      return;
    }
    if (req.method === 'PUT') {
      const chunks = [];
      req.on('data', (chunk) => chunks.push(chunk));
      req.on('end', () => {
        bodies[relative] = Buffer.concat(chunks).toString('utf8');
        const parent = relative.split('/').slice(0, -1).join('/');
        const name = relative.split('/').pop();
        if (tree[parent] && !tree[parent].includes(name)) tree[parent].push(name);
        res.writeHead(201); res.end();
      });
      return;
    }
    if (req.method === 'MKCOL') {
      if (tree[relative]) { res.writeHead(405); res.end(); return; } // already exists
      tree[relative] = [];
      const parent = relative.split('/').slice(0, -1).join('/');
      if (tree[parent]) tree[parent].push(relative.split('/').pop());
      res.writeHead(201);
      res.end();
      return;
    }
    res.writeHead(405);
    res.end();
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => resolve({ server, port: server.address().port, tree, bodies, listingStatuses }));
  });
}

function startFakeS3() {
  const objects = {
    'diary-bucket/Cowork/2026-09.md': 's3 month text',
    'diary-bucket/Cowork/Docs/notes.md': 's3 notes body',
    'diary-bucket/Cowork/Docs/binary.bin': 'not-text-but-listed',
  };
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://x');
    if (url.searchParams.get('list-type') === '2') {
      const prefix = url.searchParams.get('prefix') || '';
      const delimiter = url.searchParams.get('delimiter') || '';
      const keys = Object.keys(objects).filter((k) => k.startsWith(`diary-bucket/${prefix}`));
      const commons = new Set();
      const contents = [];
      for (const key of keys) {
        const rel = key.slice('diary-bucket/'.length);
        const rest = rel.slice(prefix.length);
        if (delimiter && rest.includes(delimiter)) {
          commons.add(prefix + rest.split(delimiter)[0] + delimiter);
        } else if (rest) {
          contents.push(rel);
        }
      }
      let xml = '<?xml version="1.0" encoding="UTF-8"?><ListBucketResult>';
      for (const c of Array.from(commons).sort()) {
        xml += `<CommonPrefixes><Prefix>${c}</Prefix></CommonPrefixes>`;
      }
      for (const key of contents.sort()) {
        xml += `<Contents><Key>${key}</Key><Size>${Buffer.byteLength(objects[`diary-bucket/${key}`])}</Size></Contents>`;
      }
      xml += '</ListBucketResult>';
      res.writeHead(200, { 'Content-Type': 'application/xml' });
      res.end(xml);
      return;
    }
    const key = decodeURIComponent(url.pathname.replace(/^\/diary-bucket\//, ''));
    const body = objects[`diary-bucket/${key}`];
    if (body === undefined) { res.writeHead(404); res.end(); return; }
    res.writeHead(200, { 'Content-Length': Buffer.byteLength(body) });
    res.end(body);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => resolve({ server, port: server.address().port }));
  });
}

// ── client-level tests against the fakes ─────────────────────────────────────

test('listFiles refuses a path safeRelativePath refuses instead of listing the root (#984)', async (t) => {
  const { server, port } = await startFakeDav();
  t.after(() => server.close());
  const conn = { kind: 'webdav', baseUrl: `http://127.0.0.1:${port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' };
  for (const bad of ['../x', 'a/../../b', '/abs', 'a\0b', './x']) {
    await assert.rejects(() => listFiles(conn, bad), (e) => e.status === 400 && e.message === 'Use a relative path inside the storage folder.', JSON.stringify(bad));
  }
  // Unchanged: '', whitespace, null and a bare '.' are the connection root (safeRelativePath
  // answers '' for all of them; only a non-empty, non-'.' input that sanitises to '' is an error).
  const root = await listFiles(conn, '');
  for (const same of ['  ', null, undefined, '.', ' . ']) assert.deepEqual(await listFiles(conn, same), root, JSON.stringify(same));
});

test('webdav browsing is rooted at the connection, not at corpusRoot', async (t) => {
  const { server, port } = await startFakeDav();
  t.after(() => server.close());
  const conn = { kind: 'webdav', baseUrl: `http://127.0.0.1:${port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' };

  // corpusRoot is where the diary keeps journal entries. Scoping every browse
  // to it meant a project could only attach sources from inside the diary
  // folder, so the whole connection is visible now and corpusRoot appears as
  // just another directory in it.
  const root = await listFiles(conn, '');
  assert.deepEqual(root.map((e) => [e.name, e.isDir]), [['Cowork', true]]);

  const docs = await listFiles(conn, 'Cowork/Docs');
  assert.deepEqual(docs.filter((e) => !e.isDir).map((e) => e.name), ['huge.md', 'image.png', 'notes.md']); // sorted

  const notes = await readTextFile(conn, 'Cowork/Docs/notes.md');
  assert.equal(notes.name, 'notes.md');
  assert.equal(notes.content, '# notes\n\nremote knowledge');

  // Oversized file is truncated to the cap, flagged.
  const huge = await readTextFile(conn, 'Cowork/Docs/huge.md');
  assert.equal(huge.truncated, true);
  assert.ok(huge.content.length <= 200_000);

  // Non-text extension rejected.
  await assert.rejects(() => readTextFile(conn, 'Cowork/Docs/image.png'), /not a supported text file/);
});

test('corpus scoping is still available for callers that want it', async (t) => {
  const { server, port } = await startFakeDav();
  t.after(() => server.close());
  const conn = { kind: 'webdav', baseUrl: `http://127.0.0.1:${port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' };

  const scoped = await listFiles(conn, '', { scope: 'corpus' });
  assert.deepEqual(scoped.map((e) => [e.name, e.isDir]), [['2026-09.md', false], ['Docs', true]]);

  const notes = await readTextFile(conn, 'Docs/notes.md', { scope: 'corpus' });
  assert.equal(notes.content, '# notes\n\nremote knowledge');
});

function startRawPropfindServer(xmlBody) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      if (req.method === 'PROPFIND') {
        res.writeHead(207, { 'Content-Type': 'application/xml' });
        res.end(xmlBody);
        return;
      }
      res.writeHead(404); res.end();
    });
    server.listen(0, '127.0.0.1', () => resolve({ server, port: server.address().port }));
  });
}

test('PROPFIND hrefs are XML-entity-decoded, and an href outside the browsed directory is skipped', async (t) => {
  const xml = `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">` +
    `<d:response><d:href>/dav/Cowork/a%26b.md</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>3</d:getcontentlength></d:prop></d:propstat></d:response>` +
    `<d:response><d:href>/dav/Cowork/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>` +
    `<d:response><d:href>/elsewhere/foreign.md</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>1</d:getcontentlength></d:prop></d:propstat></d:response>` +
    `</d:multistatus>`;
  // The real escaping happens on the wire: the server sends the entity-escaped form of "a&b.md".
  const escaped = xml.replace('/dav/Cowork/a%26b.md', '/dav/Cowork/a&amp;b.md');
  const { server, port } = await startRawPropfindServer(escaped);
  t.after(() => server.close());
  const conn = { kind: 'webdav', baseUrl: `http://127.0.0.1:${port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' };
  const entries = await listFiles(conn, 'Cowork');
  assert.deepEqual(entries.map((e) => e.name), ['a&b.md'], 'entity-decoded, and the foreign href is dropped');
});

test('an out-of-range or surrogate numeric entity in a hostile PROPFIND body does not crash the listing', async (t) => {
  const xml = `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">` +
    `<d:response><d:href>/dav/Cowork/bad&#99999999;.md</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>1</d:getcontentlength></d:prop></d:propstat></d:response>` +
    `<d:response><d:href>/dav/Cowork/bad2&#xD800;.md</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>1</d:getcontentlength></d:prop></d:propstat></d:response>` +
    `<d:response><d:href>/dav/Cowork/ok.md</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>1</d:getcontentlength></d:prop></d:propstat></d:response>` +
    `</d:multistatus>`;
  const { server, port } = await startRawPropfindServer(xml);
  t.after(() => server.close());
  const conn = { kind: 'webdav', baseUrl: `http://127.0.0.1:${port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' };
  const entries = await listFiles(conn, 'Cowork');
  // The invalid entities are left as literal text (not decoded, not thrown); the listing still
  // succeeds and includes every entry, including the well-formed one.
  assert.ok(entries.some((e) => e.name === 'ok.md'));
  assert.equal(entries.length, 3);
});

test('Nextcloud DAV listing refuses HTTP errors but accepts a valid empty 207 (#1313)', async (t) => {
  const dav = await startFakeDav(); t.after(() => dav.server.close());
  const conn = { kind: 'nextcloud', baseUrl: `http://127.0.0.1:${dav.port}/dav`, username: 'synthetic', secret: 'synthetic', corpusRoot: 'Cowork' };
  for (const status of [404, 401, 403, 503]) {
    dav.listingStatuses.set('Cowork/Docs', status);
    await assert.rejects(() => listFiles(conn, 'Cowork/Docs'), e => e.message === `storage returned ${status}`);
  }
  dav.listingStatuses.delete('Cowork/Docs');
  assert.ok((await listFiles(conn, 'Cowork/Docs')).some(e => e.name === 'notes.md'), '404 recovery returns current listing');
  dav.tree['Cowork/Docs'] = [];
  assert.deepEqual(await listFiles(conn, 'Cowork/Docs'), [], 'valid 207 empty inventory remains authoritative');
});

test('createFolder makes a directory, tolerates one that exists, and refuses S3', async (t) => {
  const { server, port } = await startFakeDav();
  t.after(() => server.close());
  const conn = { kind: 'webdav', baseUrl: `http://127.0.0.1:${port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' };

  const made = await createFolder(conn, 'Cowork/Fresh');
  assert.deepEqual(made, { path: 'Cowork/Fresh', existed: false });
  assert.ok((await listFiles(conn, 'Cowork')).some((e) => e.name === 'Fresh' && e.isDir));

  // MKCOL on an existing collection answers 405; that is not a failure.
  assert.deepEqual(await createFolder(conn, 'Cowork/Fresh'), { path: 'Cowork/Fresh', existed: true });

  // Traversal cannot escape, and an empty path is rejected outright.
  await assert.rejects(() => createFolder(conn, '../escape'), /invalid folder path/);
  await assert.rejects(() => createFolder(conn, ''), /invalid folder path/);

  // S3 has no directories, so claiming to have made one would be a lie.
  const s3 = { kind: 's3', baseUrl: 'http://127.0.0.1:1', bucket: 'b', username: 'ak', secret: 'sk' };
  await assert.rejects(() => createFolder(s3, 'anything'), /S3 has no folders/);
});

test('s3 listFiles and readTextFile honor the connection-relative contract', async (t) => {
  const { server, port } = await startFakeS3();
  t.after(() => server.close());
  const conn = { kind: 's3', baseUrl: `http://127.0.0.1:${port}`, bucket: 'diary-bucket', username: 'ak', secret: 'sk', corpusRoot: 'Cowork' };

  const root = await listFiles(conn, '');
  assert.deepEqual(root.map((e) => [e.name, e.isDir]), [['2026-09.md', false], ['Docs', true]]); // sorted

  const docs = await listFiles(conn, 'Docs');
  assert.deepEqual(docs.map((e) => [e.name, e.isDir]), [['binary.bin', false], ['notes.md', false]]);

  const notes = await readTextFile(conn, 'Docs/notes.md');
  assert.equal(notes.content, 's3 notes body');

  await assert.rejects(() => readTextFile(conn, 'Docs/binary.bin'), /not a supported text file/);
  await assert.rejects(() => readTextFile(conn, 'nope.md'), /storage returned 404/);
});

// ── capped body reads (mocked fetch; no network) ─────────────────────────────

/** A response whose body is `total` bytes of `fill`, served in 64 KiB chunks, counting pulls. */
function hugeResponse(total, fill = 'a', status = 200, prefix = '') {
  const stats = { served: 0, cancelled: false };
  const chunk = 64 * 1024;
  const body = new ReadableStream({
    pull(controller) {
      if (stats.served >= total) return controller.close();
      const n = Math.min(chunk, total - stats.served);
      const text = stats.served === 0 ? (prefix + fill.repeat(n)).slice(0, n) : fill.repeat(n);
      stats.served += n;
      controller.enqueue(new TextEncoder().encode(text));
    },
    cancel() { stats.cancelled = true; },
  }, { highWaterMark: 0 });
  const response = new Response(body, { status });
  response.text = () => { throw new Error('the whole body must never be buffered'); };
  return { response, stats };
}

function withFetch(t, impl) {
  const real = globalThis.fetch;
  globalThis.fetch = impl;
  t.after(() => { globalThis.fetch = real; });
}

const { READ_CAP } = require('./storage-client.cjs');
const HUGE = 64 * 1024 * 1024;

for (const kind of ['webdav', 's3']) {
  test(`${kind} readTextFile stops reading an oversized body at the cap and cancels it`, async (t) => {
    const { response, stats } = hugeResponse(HUGE);
    withFetch(t, async () => response);
    const conn = kind === 's3'
      ? { kind, baseUrl: 'http://s3.invalid', bucket: 'b', username: 'ak', secret: 'sk' }
      : { kind, baseUrl: 'http://dav.invalid/remote.php/dav/files/u' };
    const r = await readTextFile(conn, 'big.md');
    assert.equal(r.content.length, READ_CAP);
    assert.equal(r.truncated, true);
    assert.ok(stats.served <= READ_CAP * 4 + 128 * 1024, `read ${stats.served} bytes`);
    assert.equal(stats.cancelled, true);
  });

  test(`${kind} listing reads at most 4 MiB of an oversized body`, async (t) => {
    const entry = kind === 's3'
      ? '<ListBucketResult><Contents><Key>a.md</Key><Size>3</Size></Contents>'
      : '<d:multistatus><d:response><d:href>/remote.php/dav/files/u/a.md</d:href><d:propstat><d:prop><d:getcontentlength>3</d:getcontentlength></d:prop></d:propstat></d:response>';
    const { response, stats } = hugeResponse(HUGE, ' ', kind === 's3' ? 200 : 207, entry);
    withFetch(t, async () => response);
    const conn = kind === 's3'
      ? { kind, baseUrl: 'http://s3.invalid', bucket: 'b', username: 'ak', secret: 'sk' }
      : { kind, baseUrl: 'http://dav.invalid/remote.php/dav/files/u' };
    const entries = await listFiles(conn, '');
    assert.deepEqual(entries.map((e) => e.name), ['a.md'], 'entries inside the cap still parse');
    assert.ok(stats.served <= 4 * 1024 * 1024 + 128 * 1024, `read ${stats.served} bytes`);
    assert.equal(stats.cancelled, true);
  });
}

test('a small text body is read whole and not marked truncated', async (t) => {
  withFetch(t, async () => new Response('short and sweet \u00e9'));
  const r = await readTextFile({ kind: 'webdav', baseUrl: 'http://dav.invalid/' }, 'a.md');
  assert.deepEqual(r, { name: 'a.md', content: 'short and sweet \u00e9', truncated: false });
});

// ── route-level tests (fake WebDAV behind the real proxy routes) ─────────────

const testDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'cowork-storage-client-test-'));
process.env.DIARY_AUTH_TOKEN = 'test-cowork-token';
process.env.UI_DATA_DIR = testDataDir;
// #1071: Node saves projects.json / free-chats.json only through the Rust project store.
require('../tests/server/project-store-server.cjs').installProjectStore(testDataDir, process.env, { reranker: true });
process.env.LEGACY_AUTH_COMPAT = 'true';
process.env.PUBLIC_ORIGIN = 'http://localhost';

let handleRequest; // Initialised after the synthetic DAV endpoint also isolates RAG HTTP calls.

test.after(() => {
  if (sharedDav) sharedDav.server.close();
  fs.rmSync(testDataDir, { recursive: true, force: true });
});

async function request(url, { method = 'GET', headers = {}, body = '', peer } = {}) {
  const req = Readable.from(body ? [body] : []);
  req.url = url;
  req.method = method;
  req.headers = { host: 'localhost', ...headers };
  if (peer) req.socket = { remoteAddress: peer };
  const chunks = [];
  const responseHeaders = {};
  const res = new Writable({
    write(chunk, _encoding, callback) { chunks.push(Buffer.from(chunk)); callback(); },
  });
  res.statusCode = 200;
  res.headersSent = false;
  res.setHeader = (name, value) => { responseHeaders[name] = value; };
  res.writeHead = (status, nextHeaders = {}) => {
    res.statusCode = status;
    res.headersSent = true;
    Object.assign(responseHeaders, nextHeaders);
    return res;
  };
  const finished = new Promise((resolve, reject) => {
    res.once('finish', resolve);
    res.once('error', reject);
  });
  await handleRequest(req, res);
  await finished;
  return { status: res.statusCode, headers: responseHeaders, text: Buffer.concat(chunks).toString('utf8') };
}

let cookie = '';
let csrf = '';
let accountId = '';
let sharedDav = null;

let frontUserId = '';
test.before(async () => {
  sharedDav = await startFakeDav();
  // No model/inference endpoint: the owned DAV fixture refuses embedding POSTs with 405.
  process.env.EMBEDDING_BASE_URL = `http://127.0.0.1:${sharedDav.port}/dav`;
  ({ handleRequest } = require('./index.cjs'));
  // Sign-in is the Rust front's (#1071): the account and its session are seeded directly.
  ({ cookie, csrf, id: accountId } = require('../tests/server/seed-account.cjs').seedAccount(testDataDir, { username: 'admin', displayName: 'Admin', publicOrigin: 'http://localhost' }));
  frontUserId = accountId;
  // Connect the fake WebDAV as the user's storage. Saving it is the Rust front's (#2190 round 4):
  // Node refuses the PUT, and the row is written as the front writes it.
  const refused = await request('/api/integrations/storage', {
    method: 'PUT',
    headers: { origin: 'http://localhost', cookie, 'content-type': 'application/json', 'x-csrf-token': csrf },
    body: JSON.stringify({ kind: 'webdav', baseUrl: `http://127.0.0.1:${sharedDav.port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' }),
  });
  assert.equal(refused.status, 503);
  assert.equal(JSON.parse(refused.text).code, 'RUST_STORAGE_CONNECTION_OWNED');
  assert.equal((await saveStorage('webdav')).status, 200);
});

// The front's save of the shared fake DAV as `kind` (#2190 round 4: Rust is the row's only writer).
async function saveStorage(kind) {
  const { saveStorageAsFront } = require('../tests/server/storage-row-front.cjs');
  saveStorageAsFront(testDataDir, require('./secrets.cjs').createSecretStore(testDataDir), accountId,
    { kind, baseUrl: `http://127.0.0.1:${sharedDav.port}/dav`, username: 'u', secret: 'p', corpusRoot: 'Cowork' });
  return { status: 200 };
}

const mutationHeaders = () => ({ origin: 'http://localhost', cookie, 'content-type': 'application/json', 'x-csrf-token': csrf });

test('#1071: the storage list and the text read are the Rust front\'s; Node refuses them with 503', async () => {
  const list = await request('/api/integrations/storage/files', { headers: { cookie } });
  assert.equal(list.status, 503);
  assert.equal(JSON.parse(list.text).code, 'RUST_STORAGE_BROWSE_OWNED');
  const nested = await request('/api/integrations/storage/files/Cowork/Docs', { headers: { cookie } });
  assert.equal(nested.status, 503);
  const read = await request('/api/integrations/storage/file', { method: 'POST', headers: mutationHeaders(), body: JSON.stringify({ path: 'Cowork/Docs/notes.md' }) });
  assert.equal(read.status, 503);
  assert.equal(JSON.parse(read.text).code, 'RUST_STORAGE_BROWSE_OWNED');
});

test('browse route requires authentication', async () => {
  const response = await request('/api/integrations/storage/files');
  assert.equal(response.status, 401);
});


async function createTestProject(name, extra = {}) {
  // POST /api/projects is the Rust front's (#2191 round 2): written as its create leaves it, the folder
  // reserved as it reserves one with storage connected (#589).
  const made = createProjectAs(testDataDir, frontUserId, { name, ...extra, reserveIn: 'noevia projects' });
  // Seen at the next request start once no save of this process is in flight (rust-projects.cjs refresh).
  for (let i = 0; i < 200 && !(await workspaceProject(made.id)); i++) await new Promise((r) => setTimeout(r, 10));
  return made;
}

// #1806: the workspace list shows sources without their text; this reads one source's text.
// #2191: that route is the Rust front's; the stored text is read as the front reads it.
async function sourceText(projectId, name) {
  const r = require('../tests/server/stored-sources.cjs').sourceText(testDataDir, projectId, name);
  assert.equal(r.status, 200, JSON.stringify(r.json));
  return r.json.content;
}

// A project as the store holds it. (GET /api/workspace, which this used, is the Rust front's since the #2191
// close-out; any Node request refreshes this process's view at its start, as the canary read does.)
async function workspaceProject(id) {
  await request('/api/chat-framing/suggest', { headers: { cookie } });
  const stored = JSON.parse(fs.readFileSync(path.join(testDataDir, 'users', frontUserId, 'projects.json'), 'utf8'));
  return stored.projects.find((p) => p.id === id);
}


// A rejected config patch changes nothing, and the config route itself, are the Rust front's (#2191 round 9;
// noevia-rs crates/server-projects config.rs).

test('repeated tool calls in separate inference rounds keep distinct UI identities', async () => {
  const project = await createTestProject('Multi-round tools', { model: 'test-model', routing: 'manual' });
  const originalFetch = global.fetch;
  let rounds = 0;
  global.fetch = async () => {
    rounds++;
    const delta = rounds <= 2
      ? { tool_calls: [{ index: 0, id: `call-${rounds}`, function: { name: 'get_current_time', arguments: '{}' } }] }
      : { content: 'Both calls completed.' };
    return new Response(`data: ${JSON.stringify({ choices: [{ delta }] })}\n\ndata: [DONE]\n\n`, { headers: { 'Content-Type': 'text/event-stream' } });
  };
  try {
    const response = await request(...frontTurn({ method: 'POST', headers: mutationHeaders(), body: JSON.stringify({ projectId: project.id, spaceId: project.id, message: 'Use the clock twice', history: [] }) }, accountId));
    assert.equal(response.status, 200, response.text);
    const events = response.text.split('\n').filter((l) => l.startsWith('data: ')).map((l) => JSON.parse(l.slice(6)));
    assert.deepEqual(events.filter((e) => e.type === 'tool').map((e) => e.index), [0, 1]);
    assert.deepEqual(events.filter((e) => e.type === 'tool_result').map((e) => e.index), [0, 1]);
    assert.ok(events.some((e) => e.type === 'delta' && e.text === 'Both calls completed.'));
  } finally { global.fetch = originalFetch; }
});


// Project image assets (and their 8 MB cap) are the Rust front's routes since
// sbstndalton/noevia#1071; noevia-rs tests them.


// ── #845: S3 listing decoding and pagination (mocked fetch) ──────────────────

const s3Conn = { kind: 's3', baseUrl: 'http://s3.invalid', bucket: 'b', username: 'ak', secret: 'sk', corpusRoot: 'Cowork' };
const s3Xml = (inner, truncatedToken) => `<?xml version="1.0"?><ListBucketResult>${inner}<IsTruncated>${truncatedToken ? 'true' : 'false'}</IsTruncated>${truncatedToken ? `<NextContinuationToken>${truncatedToken}</NextContinuationToken>` : ''}</ListBucketResult>`;
const xmlResponse = (xml) => new Response(xml, { status: 200, headers: { 'Content-Type': 'application/xml' } });

test('#845: s3 keys and prefixes are XML-entity decoded so "a&b.md" lists under its real name', async (t) => {
  withFetch(t, async () => xmlResponse(s3Xml(
    '<CommonPrefixes><Prefix>Cowork/R&amp;D/</Prefix></CommonPrefixes>'
    + '<Contents><Key>Cowork/a&amp;b.md</Key><Size>3</Size></Contents>'
    + '<Contents><Key>Cowork/it&apos;s &#38; &lt;x&gt;.md</Key><Size>4</Size></Contents>')));
  const list = await listFiles(s3Conn, '');
  assert.deepEqual(list.map((e) => [e.name, e.isDir]).sort(), [['R&D', true], ["it's & <x>.md", false], ['a&b.md', false]].sort());
});

test('#845: s3 listing follows the continuation token across pages, URL-encoding it, and stops when not truncated', async (t) => {
  const seen = [];
  withFetch(t, async (url) => {
    const u = new URL(String(url));
    seen.push(u.searchParams.get('continuation-token'));
    if (!u.searchParams.has('continuation-token')) return xmlResponse(s3Xml('<Contents><Key>Cowork/one.md</Key><Size>1</Size></Contents>', 'tok+1/a&amp;b=='));
    if (u.searchParams.get('continuation-token') === 'tok+1/a&b==') return xmlResponse(s3Xml('<Contents><Key>Cowork/two.md</Key><Size>1</Size></Contents>', 'tok2'));
    return xmlResponse(s3Xml('<Contents><Key>Cowork/three.md</Key><Size>1</Size></Contents>'));
  });
  const list = await listFiles(s3Conn, '');
  assert.deepEqual(list.map((e) => e.name), ['one.md', 'three.md', 'two.md']);
  assert.deepEqual(seen, [null, 'tok+1/a&b==', 'tok2']);
});

test('#845: s3 pagination is bounded by pages even when the endpoint always says truncated, and a repeated token stops it', async (t) => {
  let calls = 0;
  withFetch(t, async () => { calls++; return xmlResponse(s3Xml(`<Contents><Key>Cowork/f${calls}.md</Key><Size>1</Size></Contents>`, `t${calls}`)); });
  const list = await listFiles(s3Conn, '');
  assert.equal(calls, 20);
  assert.equal(list.length, 20);

  let repeats = 0;
  withFetch(t, async () => { repeats++; return xmlResponse(s3Xml(`<Contents><Key>Cowork/g${repeats}.md</Key><Size>1</Size></Contents>`, 'same')); });
  const again = await listFiles(s3Conn, '');
  assert.equal(repeats, 2, 'the second page repeats the token: stop');
  assert.equal(again.length, 2);
});

test('#845: s3 listing caps the total entries', async (t) => {
  const page = (n) => s3Xml(Array.from({ length: 1000 }, (_, i) => `<Contents><Key>Cowork/p${n}-${i}.md</Key><Size>1</Size></Contents>`).join(''), `t${n}`);
  let calls = 0;
  withFetch(t, async () => xmlResponse(page(calls++)));
  const list = await listFiles(s3Conn, '');
  assert.equal(list.length, 10000);
  assert.equal(calls, 10);
});

test('#845: an s3 error on a later page fails the listing rather than returning a silent partial one', async (t) => {
  let calls = 0;
  withFetch(t, async () => (++calls === 1 ? xmlResponse(s3Xml('<Contents><Key>Cowork/a.md</Key><Size>1</Size></Contents>', 't1')) : new Response('', { status: 503 })));
  await assert.rejects(() => listFiles(s3Conn, ''), /storage returned 503/);
});

test('#845: hitting the s3 listing cap logs a warning naming the kind and prefix, never the credentials', async (t) => {
  withFetch(t, async () => xmlResponse(s3Xml('<Contents><Key>Cowork/Docs/f.md</Key><Size>1</Size></Contents>', `t${Math.random()}`)));
  const logged = [];
  const realWarn = console.warn;
  console.warn = (...a) => logged.push(a.join(' '));
  t.after(() => { console.warn = realWarn; });
  await listFiles(s3Conn, 'Docs');
  assert.equal(logged.length, 1);
  assert.match(logged[0], /s3 listing of "Cowork\/Docs\/" stopped at the cap/);
  assert.doesNotMatch(logged[0], /\bsk\b|\bak\b/, 'no credentials');
  // A complete listing stays quiet.
  logged.length = 0;
  withFetch(t, async () => xmlResponse(s3Xml('<Contents><Key>Cowork/a.md</Key><Size>1</Size></Contents>')));
  await listFiles(s3Conn, '');
  assert.deepEqual(logged, []);
});

test('Diary C.1: writeFile infers textual Content-Type from extension and keeps octet-stream for unknown', async (t) => {
  const davConn = { kind: 'webdav', baseUrl: 'https://dav.example.test', username: 'u', secret: 's' };
  const seen = [];
  withFetch(t, async (_url, init) => {
    seen.push(init.headers['Content-Type']);
    return new Response('', { status: 201, headers: { etag: '"e1"' } });
  });
  const cases = [
    ['Notes/diary.md', 'text/markdown; charset=utf-8'],
    ['Notes/UPPER.MD', 'text/markdown; charset=utf-8'],
    ['Notes/a.txt', 'text/plain; charset=utf-8'],
    ['data/config.json', 'application/json'],
    ['data/table.csv', 'text/csv; charset=utf-8'],
    ['data/a.yml', 'application/yaml'],
    ['data/b.yaml', 'application/yaml'],
    ['web/index.html', 'text/html; charset=utf-8'],
    ['web/old.htm', 'text/html; charset=utf-8'],
    ['bin/a.bin', 'application/octet-stream'],
    ['Notes/README', 'application/octet-stream'],
  ];
  const { writeFile } = require('./storage-client.cjs');
  for (const [filePath] of cases) {
    await writeFile(davConn, filePath, Buffer.from('hello'));
  }
  assert.deepEqual(seen, cases.map(([, ct]) => ct));
});
