'use strict';
// #317: the AI pane's Available search also takes what the Engine page's "Get a model" section takes (that section stays until the AI pane's catalogue is on in production, #321). A pasted repository link or id opens that
// repository's files (the pasted file or quant marked, and listed even when the fit switch would hide it); a direct https link to one .gguf file opens the
// same approve dialog and, only after Download is pressed, the same download call. Bad links are plain sentences and ask nothing; search words are still
// a search. The downloads tray is docked under the page from the md breakpoint up
// (layout is checked in qa/v2-ai-pane-s5.cjs), starts folded there unless an auto-tune waits for Start, and unfolds when something new arrives.
// Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const group = (quant, p, bytes) => ({ shardBase: '', shards: null, bytes, quant, projector: false, files: [{ path: p, bytes }], fit: [] });
const REPOS = {
  'synthetic/Paste-GGUF': [group('Q4_K_M', 'Paste-Q4_K_M.gguf', 5e9), group('Q8_0', 'Paste-Q8_0.gguf', 9e9), group('F16', 'Paste-F16.gguf', 300e9)],
};
const ERRORS = {
  'busy/repo': '429 Client Error: Too Many Requests',
  'down/repo': 'ConnectionError: Max retries exceeded',
  'gone/repo': '401 Client Error: Repository Not Found',
};
const DEVICES = { measuredAt: new Date().toISOString(), machines: [
  { machineId: 'modelhost', name: 'MODELHOST', kind: 'engine', source: 'agent', reason: null, devices: [{ id: 'gpu0', kind: 'gpu', name: 'Synth card', inference: true, memTotalBytes: 16 * 1073741824, memUsedBytes: 0 }] },
] };

function fixture({ free = 412e9, delays = {}, jobs = [], queue = [], unregistered = [], setUps = [] } = {}) {
  const later = (ms) => new Promise((r) => setTimeout(r, ms));
  return async (rel, method) => {
    const p = rel.split('?')[0];
    const wait = delays[`${method} ${p}${rel.includes('?') ? `?${rel.split('?')[1]}` : ''}`];
    if (wait) await later(wait);
    if (p === '/api/features') return { flags: { aiPane: true, aiProviders: true, engineView: true, modelCatalog: true } };
    if (p === '/api/providers' && method === 'GET') return { providers: [] };
    if (p === '/api/providers/drivers') return { drivers: [] };
    if (p === '/api/providers/status') return { providers: [] };
    if (p === '/api/models/machines') return { machines: [{ id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', address: 'http://10.0.0.2:18000', services: [] }], services: [], health: { machines: { modelhost: 'up' } } };
    if (p === '/api/models/installed') return [];
    if (p === '/api/models/inference-budget') return { budgetGib: 24, auto: { gib: 24, vramGib: 16 } };
    if (p === '/api/engine/devices') return DEVICES;
    if (p === '/api/models/hardware') return { supported: true, devices: [{ index: 0, vramTotalMib: 16 * 1024 }], ram: { usableForModelsMib: 8 * 1024 } };
    if (p === '/api/model-manager/search') return { results: [{ id: 'synthetic/Paste-GGUF', downloads: 9, options: [{ path: 'Paste-Q4_K_M.gguf', bytes: 5e9, quant: 'Q4_K_M', fits: true }], downloaded: [] }] };
    if (p === '/api/model-manager/search/repo') {
      const repo = new URL(`http://x${rel}`).searchParams.get('repo');
      return ERRORS[repo] ? { repo, groups: [], error: ERRORS[repo] } : REPOS[repo] ? { repo, groups: REPOS[repo], gated: '' } : { repo, groups: [], error: '404 Client Error' };
    }
    if (p === '/api/model-manager/overview') return { modelsDir: { path: '/models', disk: { free } } };
    if (p === '/api/model-manager/downloads' && method === 'GET') return { jobs };
    if (p === '/api/model-manager/downloads' && method === 'POST') return { queued: ['x'] };
    if (p === '/api/model-manager/sections' && method === 'GET') return { revision: 'r0', unregistered };
    let m;
    if ((m = /^\/api\/model-manager\/sections\/([^/]+)\/safe-defaults$/.exec(p)) && method === 'POST') { setUps.push(decodeURIComponent(m[1])); return { ok: true }; }
    if (p === '/api/models/presets/reload' && method === 'POST') return { unloaded: [] };
    if (p === '/api/models/autotune/queue') return queue === null ? undefined : { items: queue };
    if (p === '/api/models/autotune/untuned') return { models: [], skipped: [], skipsHandTuned: true };
    if (p === '/api/models/auto-roles') return { roles: {} };
    return undefined;
  };
}
const textOf = (el) => (el ? el.textContent.replace(/\s+/g, ' ').trim() : '');
const posts = (d, re) => d.requests.filter((r) => r.method === 'POST' && re.test(r.url));
const lookups = (d) => d.requests.filter((r) => r.url.startsWith('/api/model-manager/search'));

async function openAvailable(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
  await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
  await d.waitFor(() => d.q('[data-models-view="available"]'), { what: 'the Available view switch' });
  await d.click(d.q('[data-models-view="available"]'));
  await d.waitFor(() => d.q('[data-hub-search]'), { what: 'the search field' });
}
async function submit(d, text) {
  await d.setValue(d.q('[data-hub-search]'), text);
  await d.act(async () => { d.q('[data-hub-search]').form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
  await d.settle(80);
}
const row = (d, repo, quant) => d.q(`[data-hub-result="${repo}"] [data-quant-row="${quant}"]`);
const alertText = (d) => textOf(d.q('[data-ai-models] [role="alert"]'));

// ---------- Available takes a pasted link ----------

test('a pasted repository link opens that repository\'s files at once (no search), with the pasted quant marked and listed even when it does not fit', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAvailable(d);
    await submit(d, 'https://huggingface.co/synthetic/Paste-GGUF/tree/main');
    await d.waitFor(() => row(d, 'synthetic/Paste-GGUF', 'Q4_K_M'), { what: 'the pasted repository files' });
    assert.deepEqual(lookups(d).map((r) => r.url), ['/api/model-manager/search/repo?repo=synthetic%2FPaste-GGUF'], 'the repository route, not a search');
    assert.equal(d.q('[data-hub-result="synthetic/Paste-GGUF"] button[aria-expanded]').getAttribute('aria-expanded'), 'true');
    assert.equal(d.qa('[data-wanted]').length, 0, 'a bare repository link marks nothing');
    // The id form with a quant: that quant is marked, and the too-big one is listed although "only show models that fit" is on.
    await submit(d, 'synthetic/Paste-GGUF:F16');
    await d.waitFor(() => row(d, 'synthetic/Paste-GGUF', 'F16'), { what: 'the pasted quant' });
    assert.equal(row(d, 'synthetic/Paste-GGUF', 'F16').hasAttribute('data-wanted'), true);
    assert.equal(row(d, 'synthetic/Paste-GGUF', 'F16').querySelector('[data-fit]').getAttribute('data-fit'), 'tooBig');
    assert.equal(row(d, 'synthetic/Paste-GGUF', 'Q8_0').hasAttribute('data-wanted'), false);
    // A file link marks that file; a quant the repository does not have says so.
    await submit(d, 'https://huggingface.co/synthetic/Paste-GGUF/blob/main/Paste-Q8_0.gguf');
    await d.waitFor(() => row(d, 'synthetic/Paste-GGUF', 'Q8_0')?.hasAttribute('data-wanted'), { what: 'the pasted file marked' });
    await submit(d, 'synthetic/Paste-GGUF:Q2_K');
    await d.waitFor(() => d.q('[data-want-missing]'), { what: 'the missing quant note' });
    assert.equal(textOf(d.q('[data-want-missing]')), 'Q2_K is not in this repository. Pick one of the files below.');
    assert.equal(posts(d, /\/downloads$/).length, 0, 'nothing downloaded by a paste');
  });
});

test('a file of a pasted repository downloads only through the approve dialog, with the model service\'s own body', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAvailable(d);
    await submit(d, 'synthetic/Paste-GGUF:Q8_0');
    await d.waitFor(() => row(d, 'synthetic/Paste-GGUF', 'Q8_0'), { what: 'files' });
    await d.click(row(d, 'synthetic/Paste-GGUF', 'Q8_0').querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-where]') && /\/models/.test(textOf(d.q('[data-approve-where]'))), { what: 'approve dialog' });
    assert.equal(textOf(d.q('[data-approve-size]')), 'Size: 9.0 GB');
    assert.equal(posts(d, /\/downloads$/).length, 0, 'nothing before the OK');
    assert.equal(d.q('[data-approve-confirm]').disabled, true, 'pasted repo whose publisher was not verified requires the extra yes');
    await d.click(d.q('[data-approve-untrusted-confirm]'));
    await d.click(d.q('[data-approve-confirm]'));
    await d.waitFor(() => d.q('[data-download-result]'), { what: 'queued notice' });
    assert.deepEqual(posts(d, /\/downloads$/).map((r) => r.body), [{ repo: 'synthetic/Paste-GGUF', path: 'Paste-Q8_0.gguf', placement: 'single-gpu', target: '' }]);
  });
});

test('a pasted direct file link opens the approve dialog with its host; Download queues it as a link download, Cancel sends nothing', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAvailable(d);
    await submit(d, 'https://files.example.net/models/tiny-Q4_0.gguf');
    await d.waitFor(() => d.q('[data-approve-from]') && d.q('[data-approve-where]') && /\/models/.test(textOf(d.q('[data-approve-where]'))), { what: 'approve dialog for a link' });
    const dialog = d.q('[data-approve-download]');
    assert.match(textOf(dialog), /Download tiny-Q4_0\.gguf\?/);
    assert.equal(textOf(dialog.querySelector('[data-approve-from]')), 'From files.example.net');
    assert.match(textOf(dialog), /The size shows once the download starts/);
    assert.equal(lookups(d).length, 0, 'a direct link asks the hub nothing');
    await d.click(d.byText('[data-approve-download] button', 'Cancel'));
    await d.settle(80);
    assert.equal(posts(d, /\/downloads$/).length, 0, 'Cancel sends nothing');
    await submit(d, 'https://files.example.net/models/tiny-Q4_0.gguf');
    await d.waitFor(() => d.q('[data-approve-confirm]'), { what: 'the dialog again' });
    assert.equal(d.q('[data-approve-confirm]').disabled, true, 'direct URL requires the extra yes');
    await d.click(d.q('[data-approve-untrusted-confirm]'));
    await d.click(d.q('[data-approve-confirm]'));
    await d.waitFor(() => d.q('[data-download-result]'), { what: 'queued notice' });
    assert.deepEqual(posts(d, /\/downloads$/).map((r) => r.body), [{ url: 'https://files.example.net/models/tiny-Q4_0.gguf', filename: 'tiny-Q4_0.gguf', placement: 'single-gpu', target: '' }]);
    assert.equal(d.q('[data-hub-search]').value, '', 'the field is cleared for the next one');
  });
});

test('refused links are plain sentences and ask nothing; search words are still a search', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAvailable(d);
    await submit(d, 'https://me:secret@files.example.net/models/tiny-Q4_0.gguf');
    assert.match(alertText(d), /user name or password/);
    assert.equal(d.q('[data-hub-search]').getAttribute('aria-invalid'), 'true');
    await submit(d, 'https://files.example.net/models/..%2Fetc.gguf');
    assert.match(alertText(d), /file name in that link cannot be used/);
    await submit(d, 'https://huggingface.co/a/b/blob/main/README.md');
    assert.match(alertText(d), /not a GGUF model file/);
    await submit(d, 'http://files.example.net/x.gguf');
    assert.match(alertText(d), /Only https links/);
    assert.equal(d.requests.some((r) => r.url.startsWith('/api/model-manager/')), false, 'no lookup and no download for a refused link');
    assert.equal(/secret@/.test(d.text()), false);
    await submit(d, 'synthetic paste');
    await d.waitFor(() => d.q('[data-hub-result="synthetic/Paste-GGUF"]'), { what: 'search results' });
    assert.equal(lookups(d).some((r) => /^\/api\/model-manager\/search\?q=synthetic%20paste/.test(r.url)), true, 'words go to the search');
  });
});

test('a repository the hub refuses says which refusal it was, never the service\'s words', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAvailable(d);
    for (const [repo, want] of [['busy/repo', /limiting requests right now/], ['down/repo', /Could not reach Hugging Face right now/], ['gone/repo', /did not find gone\/repo, or it is private/], ['nobody/nothing', /did not find nobody\/nothing/]]) {
      await submit(d, repo);
      await d.waitFor(() => d.q(`[data-hub-result="${repo}"] [role="alert"]`), { what: `${repo} refusal` });
      assert.match(textOf(d.q(`[data-hub-result="${repo}"] [role="alert"]`)), want, repo);
    }
    assert.equal(/Client Error|ConnectionError/.test(d.text()), false);
  });
});

test('only the newest search or paste answers, even when an older search comes back later', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture({ delays: { 'GET /api/model-manager/search?q=slow&limit=20&showUnsuitable=true&trustedOnly=false': 400 } }) }, async (d) => {
    await openAvailable(d);
    await submit(d, 'slow');
    await submit(d, 'synthetic/Paste-GGUF');
    await d.waitFor(() => row(d, 'synthetic/Paste-GGUF', 'Q4_K_M'), { what: 'the pasted repository' });
    await d.settle(500);
    assert.deepEqual(d.qa('[data-hub-result]').map((n) => n.getAttribute('data-hub-result')), ['synthetic/Paste-GGUF']);
  });
});

test('a file bigger than the free space on the models disk cannot be approved, and says so', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture({ free: 6e9 }) }, async (d) => {
    await openAvailable(d);
    await submit(d, 'synthetic/Paste-GGUF:Q8_0');
    await d.waitFor(() => row(d, 'synthetic/Paste-GGUF', 'Q8_0'), { what: 'files' });
    await d.click(row(d, 'synthetic/Paste-GGUF', 'Q8_0').querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-no-room]'), { what: 'no room note' });
    assert.equal(textOf(d.q('[data-approve-no-room]')), 'Not enough room: the models disk has 6.0 GB free.');
    assert.equal(d.q('[data-approve-confirm]').disabled, true);
    assert.equal(posts(d, /\/downloads$/).length, 0);
  });
});

// ---------- The tray: docked on desktop, folded unless something needs the owner ----------

async function openTray(d) {
  const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
  await d.mount(d.React.createElement(DownloadsTray));
  await d.waitFor(() => d.q('[data-downloads-tray] [data-tray-toggle]'), { what: 'the tray', timeout: 4000 });
}
const expanded = (d) => d.q('[data-tray-toggle]').getAttribute('aria-expanded');
const running = (id, name) => ({ id, repo: 'synthetic/Paste-GGUF', filename: name, status: 'downloading', pct: 10, bytes: 5e9, downloaded: 1e9 });

test('desktop tray: a download that was already running when the page opened starts folded (the header counts it); a new one unfolds it', async () => {
  const jobs = [running('j1', 'Paste-Q4_K_M.gguf')];
  await withDom(server, { role: 'admin', hash: '#/chat', handler: fixture({ jobs }) }, async (d) => {
    await openTray(d);
    await d.settle(150);
    assert.equal(expanded(d), 'false');
    assert.equal(textOf(d.q('[data-tray-toggle]')), 'Downloads · 1 running');
    assert.equal(d.q('[data-tray-job]') !== null, false, 'folded: the rows are not drawn');
    jobs.push(running('j2', 'Paste-Q8_0.gguf'));
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => expanded(d) === 'true', { what: 'unfolded for the new download' });
    assert.equal(d.qa('[data-tray-job]').length, 2);
    // Folding again is the owner's choice: the next poll does not undo it.
    await d.click(d.q('[data-tray-toggle]'));
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.settle(150);
    assert.equal(expanded(d), 'false');
  });
});

test('desktop tray: an auto-tune waiting for Start shows unfolded on load; a phone starts folded and stays folded when something arrives', async () => {
  const queue = [{ id: 't1', model: 'Paste-Q4_K_M', repo: 'synthetic/Paste-GGUF', file: 'Paste-Q4_K_M.gguf', state: 'waiting', card: null }];
  await withDom(server, { role: 'admin', hash: '#/chat', handler: fixture({ queue }) }, async (d) => {
    await openTray(d);
    await d.waitFor(() => expanded(d) === 'true', { what: 'unfolded for the waiting auto-tune' });
    assert.equal(d.q('[data-tray-tune="t1"] [data-tune-start]') !== null, true);
  });
  const jobs = [running('j1', 'Paste-Q4_K_M.gguf')];
  await withDom(server, { role: 'admin', hash: '#/chat', handler: fixture({ jobs, queue }) }, async (d) => {
    d.w.matchMedia = (qr) => ({ matches: /max-width: 767px/.test(qr), addEventListener() {}, removeEventListener() {} });
    await openTray(d);
    await d.settle(150);
    assert.equal(expanded(d), 'false', 'a phone starts folded even with a waiting auto-tune');
    jobs.push(running('j2', 'Paste-Q8_0.gguf'));
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.settle(150);
    assert.equal(expanded(d), 'false', 'and never unfolds by itself over the page');
  });
});

test('the tray is docked from the md breakpoint up: the last child of the shell\'s main column, static there, so the page ends above it', () => {
  const read = (p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', p), 'utf8');
  const panel = read('components/ui/corner-panel.tsx');
  assert.match(panel, /md:static/);
  assert.match(panel, /md:self-end/);
  assert.doesNotMatch(panel, /md:bottom-0/);
  const shell = read('shell/AppShell.tsx');
  const main = shell.slice(shell.indexOf('<main'), shell.indexOf('</main>'));
  assert.ok(main.lastIndexOf('<DownloadsTray />') > main.indexOf('<SurfaceView'), 'the tray comes after the page in the main column');
});
