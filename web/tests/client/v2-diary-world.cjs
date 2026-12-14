'use strict';
// One in-memory Diary for the v2 Diary tests (rows E4 to E7): the same routes and bodies classic's client uses, answered from a
// small state object so a test can read what was sent and flip a failure on. Synthetic text only. Not a test file itself.
const { json } = require('./v2-dom-harness.cjs');

const SHARING = { available: true, scope: 'off', endpointScope: 'lan', cleartext: true, port: 8022, url: 'http://noevia.local:8022/dav/sam', eligible: true };

function world(over = {}) {
  const st = {
    files: {
      'Entries/2026-11-20.md': { content: '# 2026-11-20\n\nSynthetic entry about a walk by the river. See [[Garden plan]].\n', version: 'v1' },
      'Garden plan.md': { content: '# Garden plan\n\nPlant beans. Back to [[Entries/2026-11-20]].\n', version: 'v1' },
      'Notes/Ideas.md': { content: '# Ideas\n\nLink to [[Garden plan]].\n', version: 'v1' },
      'Notes/Reading list.md': { content: '# Reading list\n\nNothing yet.\n', version: 'v1' },
    },
    counter: 1,
    storage: { mode: 'managed', backup: 'complete', lastBackedUp: 1700000000 },
    storageKind: 'nextcloud',
    statusFails: false, statusDelayMs: 0,
    importFails: false, importCalls: [],
    trash: [], trashFails: false, restoreFails: false, listFails: false, failNextWrite: null,
    exportFails: false, importZipFails: false, importZipCalls: [],
    sharing: { ...SHARING }, sharingFails: false, sharingPutFails: false,
    connectors: [], connectorFails: false, connectorMakeFails: false, connectorRevokeFails: false, seq: 0,
    context: null, contextFails: false, extrasConfigFails: false,
    // On this day: the cards the server would answer with, and a switch for a failed read.
    onThisDay: [], onThisDayFails: false, onThisDayCalls: [],
    ...over,
  };
  const dirEntries = (dir) => {
    const prefix = dir ? `${dir}/` : '';
    const seen = new Map();
    for (const p of Object.keys(st.files)) {
      if (!p.startsWith(prefix)) continue;
      const rest = p.slice(prefix.length);
      const slash = rest.indexOf('/');
      if (slash === -1) seen.set(p, { path: p, name: rest, isDir: false });
      else { const d = prefix + rest.slice(0, slash); seen.set(d, { path: d, name: rest.slice(0, slash), isDir: true }); }
    }
    return [...seen.values()];
  };
  const handler = (rel, method, body, requests) => {
    let m;
    if (rel === '/api/diary/storage-status' && method === 'GET') {
      if (st.statusFails) return json({ error: 'HTTP 503 /api/diary/storage-status' }, 503);
      if (st.statusDelayMs) return new Promise((r) => setTimeout(() => r(json(st.storage)), st.statusDelayMs));
      return st.storage;
    }
    if (rel.startsWith('/api/diary/on-this-day') && method === 'GET') {
      st.onThisDayCalls.push(rel);
      if (st.onThisDayFails) return json({ error: 'The Diary is unavailable right now. Try again shortly.', code: 'diaryUnavailable' }, 503);
      return { today: '2026-12-14', timezone: 'UTC', entries: st.onThisDay };
    }
    if (rel === '/api/integrations/storage' && method === 'GET') return { kind: st.storageKind, baseUrl: '', username: '', corpusRoot: '' };
    if (rel === '/api/diary/storage-import' && method === 'POST') {
      st.importCalls.push(body);
      if (st.importFails) return json({ error: 'boom' }, 500);
      const files = [{ path: 'Entries/2026-11-20.md', bytes: 120 }, { path: 'MEMORY.md', bytes: 300 }];
      if (!body || !body.fingerprint) return { fingerprint: 'fp1', fileCount: 2, bytes: 420, files };
      st.storage = { mode: 'managed', backup: 'not_configured', lastBackedUp: null };
      return { ok: true };
    }
    if (rel === '/api/diary/source' && method === 'GET') {
      const ids = [...new Set(Object.keys(st.files).map((f) => /^Entries\/(\d{4}-\d{2})-\d{2}\.md$/.exec(f)).filter(Boolean).map((x) => x[1]))].sort().reverse();
      return { source: 'synthetic', months: ids.map((id) => ({ id, label: id })) };
    }
    if ((m = /^\/api\/diary\/today\?month=(.+)$/.exec(rel)) && method === 'GET') {
      const month = decodeURIComponent(m[1]);
      return { todayLog: Object.keys(st.files).filter((f) => f.startsWith(`Entries/${month}-`)).sort().map((f) => st.files[f].content).join('\n'), standing: '' };
    }
    if ((m = /^\/api\/diary\/files\?path=(.*)$/.exec(rel)) && method === 'GET') {
      if (st.listFails) return json({ error: 'HTTP 424 /api/diary/files', code: 'storageLoginRejected' }, 424);
      return { files: dirEntries(decodeURIComponent(m[1])) };
    }
    if (rel === '/api/diary/file' && method === 'POST') { const f = st.files[body.path]; return { path: body.path, content: f ? f.content : null, version: f ? f.version : null }; }
    if (rel === '/api/diary/file' && method === 'PUT') {
      const fail = st.failNextWrite; st.failNextWrite = null;
      if (fail === 'unavailable') return json({ error: 'The Diary is down.', code: 'diaryUnavailable', saved: false }, 503);
      const cur = st.files[body.path];
      if ((cur ? cur.version : null) !== (body.version ?? null)) return json({ error: `${body.path} changed. Compare the stored version before saving.` }, 409);
      st.counter += 1;
      st.files[body.path] = { content: String(body.content ?? ''), version: `v${st.counter}` };
      return { path: body.path, content: st.files[body.path].content, version: st.files[body.path].version };
    }
    if (rel.startsWith('/api/diary/workspace-trash') && method === 'GET') {
      if (st.trashFails) return json({ error: 'HTTP 500 /api/diary/workspace-trash' }, 500);
      return { records: st.trash, next: null };
    }
    if (rel === '/api/diary/workspace-trash' && method === 'POST') {
      if (body.action === 'trash') {
        if (st.trashFails) return json({ error: 'boom' }, 500);
        const f = st.files[body.path];
        if (!f || f.version !== body.version) return json({ error: 'That file changed. Open it again before moving it to Trash.' }, 409);
        delete st.files[body.path];
        const rec = { id: body.id, path: body.path, version: body.version, state: 'trashed', trashedAt: 1700000000 };
        st.trash.push({ ...rec, content: f.content });
        return rec;
      }
      if (body.action === 'restore') {
        if (st.restoreFails) return json({ error: 'boom' }, 500);
        const rec = st.trash.find((r) => r.id === body.id);
        if (!rec) return json({ error: 'That item is not in the Trash.' }, 404);
        if (st.files[rec.path]) return json({ error: 'A file is already at the original path, so it cannot be restored.' }, 409);
        st.counter += 1;
        st.files[rec.path] = { content: rec.content, version: `v${st.counter}` };
        rec.state = 'restored';
        return { id: rec.id, path: rec.path, version: rec.version, state: 'restored', trashedAt: rec.trashedAt };
      }
    }
    if (rel === '/api/diary/workspace-export' && method === 'GET') {
      if (st.exportFails) return json({ error: 'boom' }, 500);
      return new Response('PK-synthetic-zip', { status: 200, headers: { 'content-type': 'application/zip' } });
    }
    if ((m = /^\/api\/diary\/workspace-import\?(.*)$/.exec(rel)) && method === 'POST') {
      const q = new URLSearchParams(m[1]);
      st.importZipCalls.push({ action: q.get('action'), name: q.get('name'), fingerprint: q.get('fingerprint') });
      if (st.importZipFails) return json({ error: 'boom' }, 500);
      const conflicts = Object.keys(st.files).some((p) => p.startsWith(`Imports/${q.get('name')}/`)) ? [`Imports/${q.get('name')}`] : [];
      if (q.get('action') === 'apply') return { fileCount: 2, destination: `Imports/${q.get('name')}` };
      return { fingerprint: 'zfp', destination: `Imports/${q.get('name')}`, fileCount: 2, bytes: 640, files: ['a.md', 'b/c.md'], directories: ['b'], conflicts, duplicates: [] };
    }
    if (rel === '/api/profile/sharing' && method === 'GET') return st.sharingFails ? json({ error: 'HTTP 500 /api/profile/sharing' }, 500) : st.sharing;
    if (rel === '/api/profile/sharing' && method === 'PUT') {
      if (st.sharingPutFails) return json({ error: 'boom' }, 500);
      st.sharing = { ...st.sharing, scope: body.scope };
      return st.sharing;
    }
    if (rel === '/api/profile/diary-connectors' && method === 'GET') return st.connectorFails ? json({ error: 'HTTP 500 /api/profile/diary-connectors' }, 500) : { connectors: st.connectors };
    if (rel === '/api/profile/diary-connectors' && method === 'POST') {
      if (st.connectorMakeFails) return json({ error: 'boom' }, 500);
      const c = { id: `dc${++st.seq}`, name: body.name, createdAt: 1700000000000 };
      st.connectors = [...st.connectors, c];
      return { id: c.id, token: 'qa-connector-secret-7h2k9' };
    }
    if ((m = /^\/api\/profile\/diary-connectors\/([^/]+)$/.exec(rel)) && method === 'DELETE') {
      if (st.connectorRevokeFails) return json({ error: 'boom' }, 500);
      st.connectors = st.connectors.filter((c) => c.id !== m[1]);
      return { ok: true };
    }
    if (rel === '/api/profile' && method === 'GET') return { user: { id: 'u1', username: 'sam', displayName: 'Sam', role: 'member', disabled: false, diaryEnabled: true }, passkeys: [], sessions: [] };
    if (rel === '/api/diary/context' && method === 'GET') return st.contextFails ? json({ error: 'HTTP 500 /api/diary/context' }, 500) : { project: st.context };
    if (rel === '/api/diary/context' && method === 'POST') {
      if (st.contextFails) return json({ error: 'boom' }, 500);
      st.context = st.context || { id: 'diary-extras', name: 'Diary extras', goal: '', instructions: '', memories: [], routing: 'auto', toolboxes: ['core'], projectFolder: 'Noevia/Diary extras', files: [{ name: 'Noevia/Diary extras/notes.md', source: 'upload', attachment: { id: 'a1', bytes: 900, group: 'Text', state: 'extracted' } }] };
      return { project: st.context };
    }
    if (rel === '/api/projects/diary-extras/config' && method === 'POST') { if (st.extrasConfigFails) return json({ error: 'boom' }, 500); Object.assign(st.context, body); return { ok: true }; }
    if (rel === '/api/projects/diary-extras/files' && method === 'DELETE') { if (st.extrasConfigFails) return json({ error: 'boom' }, 500); st.context.files = st.context.files.filter((f) => f.name !== body.path); return { ok: true }; }
    if (rel === '/api/toolboxes' && method === 'GET') return { toolboxes: [{ id: 'core', label: 'Core', description: 'The basics' }, { id: 'web-search', label: 'Web search', description: 'Search the web' }], mcp: { enabled: false } };
    return undefined;
  };
  return { st, handler };
}

module.exports = { world, SHARING };
