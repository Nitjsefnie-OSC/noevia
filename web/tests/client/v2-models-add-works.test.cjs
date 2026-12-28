'use strict';
// "Add a model" end-to-end (hub/design/models-page-2026-12-27/BUILD.md):
// 1. Nothing hidden without a word: searchHub asks for trustedOnly=false, marks unknown publishers, requires one extra yes
//    before downloading from an unknown publisher, reports hiddenUntrusted with a Show all button if a server still hides any,
//    and says "Nothing found" only when nothing was found (never when hiddenUntrusted > 0 or fitOnly hid all results).
// 2. Fit verdict never from search's fixed 6 GB (smallestFit): uses /api/models/plan or /api/models/hardware, else "Not checked yet".
// 3. While searching (up to 10 s): says so, keeps previous results visible with aria-busy, and offers a Stop button that aborts cleanly.
// 4. End-to-end silent-failure repairs: download failure reasons (never raw tracebacks), connection loss banner keeping Cancel,
//    post-download registration runs even when /api/models/autotune/queue is active and after reload, 409 modelsBusy != exists,
//    and newly finished models appear immediately in useChatModels and AutoRolesEditor via MODELS_CHANGED.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const HARDWARE = {
  supported: true,
  devices: [{ index: 0, vramTotalMib: 16 * 1024 }, { index: 1, vramTotalMib: 16 * 1024 }],
  ram: { usableForModelsMib: 40 * 1024 },
};
const DEVICES = {
  measuredAt: new Date().toISOString(),
  machines: [{
    machineId: 'modelhost', name: 'MODELHOST', kind: 'engine', source: 'agent', reason: null,
    devices: [
      { id: 'gpu0', kind: 'gpu', name: 'Synth GPU0', inference: true, memTotalBytes: 16 * GIB, memUsedBytes: 0 },
      { id: 'gpu1', kind: 'gpu', name: 'Synth GPU1', inference: true, memTotalBytes: 16 * GIB, memUsedBytes: 0 },
    ],
  }],
};
const BUDGET = { budgetGib: 72, minGib: 4, maxGib: 96, defaultGib: 24, auto: { gib: 72, vramGib: 32 } };

/** Real search.rs JSON shape: fixed 3.9 GB budgetGb, counts, trusted list, per-result owner/trusted/options. */
function realSearchAnswer(rows, { hiddenUntrusted = 0, trustedList = ['bartowski', 'unsloth'] } = {}) {
  return {
    budgetGb: 3.9,
    hubUrl: 'https://huggingface.co/models?filter=gguf&sort=trending',
    counts: { found: rows.length + hiddenUntrusted, shown: rows.length, hiddenUntrusted, hiddenUnsuitable: 0 },
    trusted: trustedList,
    results: rows.map((r) => ({
      id: r.id,
      owner: r.owner ?? r.id.split('/')[0],
      downloads: r.downloads ?? 500,
      likes: 12,
      lastModified: '2026-12-20T00:00:00Z',
      ageDays: 7,
      license: 'apache-2.0',
      tags: ['gguf'],
      params: r.params ?? 4,
      activeParams: null,
      moe: false,
      vision: false,
      trusted: r.trusted,
      options: (r.options ?? [{ path: `${r.id.split('/')[1]}-Q4_K_M.gguf`, bytes: 10e9, quant: 'Q4_K_M', fits: false }]).map((o) => ({
        path: o.path,
        bytes: o.bytes,
        shards: 1,
        gb: Number((o.bytes / 1e9).toFixed(2)),
        quant: o.quant,
        params: r.params ?? 4,
        activeParams: null,
        // Deliberately false (6 GB -> 3.9 GB budget) to prove UI ignores search's smallestFit.
        fits: o.fits ?? false,
        reasons: o.fits ? [] : ['10.0 GB does not fit the 3.9 GB the GPU can hold'],
      })),
      best: null,
      suitable: false,
      reasons: ['10.0 GB does not fit the 3.9 GB the GPU can hold'],
      score: r.trusted ? 0.5 : 0,
      popularity: 400,
      avatar: '',
      downloaded: r.downloaded ?? [],
    })),
  };
}

const group = (quant, path, bytes, fit = [{ verdict: 'oom' }]) => ({
  shardBase: '', shards: null, bytes, quant, projector: false, files: [{ path, bytes }], fit,
});

const textOf = (el) => (el ? el.textContent.replace(/\s+/g, ' ').trim() : '');
const posts = (d, re) => d.requests.filter((r) => r.method === 'POST' && re.test(r.url));

function makeFixture({
  searchHandler,
  repoHandler,
  hardware = HARDWARE,
  devices = DEVICES,
  budget = BUDGET,
  planHandler,
  jobs = [],
  jobsError = false,
  queue = [],
  unregistered = [],
  sectionsHandler,
  safeDefaultsHandler,
  reloadStatus = 200,
  installed = [{ name: 'synth-chat-8b', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false }],
  onSafeDefaults,
} = {}) {
  return async (rel, method, body) => {
    const p = rel.split('?')[0];
    const params = new URL(`http://x${rel}`).searchParams;
    if (p === '/api/features') return { flags: { aiPane: true, aiProviders: true, engineView: true, modelCatalog: true } };
    if (p === '/api/providers' && method === 'GET') return { providers: [] };
    if (p === '/api/providers/drivers') return { drivers: [] };
    if (p === '/api/providers/status') return { providers: [] };
    if (p === '/api/models/machines') return { machines: [{ id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', address: 'http://198.51.100.10:18000', services: [] }], services: [], health: { machines: { modelhost: 'up' } } };
    if (p === '/api/models/installed') return installed;
    if (p === '/api/models/delete' && method === 'POST') return { rolesCleared: [], fileDeleted: true };
    if (p === '/api/models/auto-roles' || p === '/api/auto-roles') return { roles: { fast: 'synth-chat-8b', smart: 'synth-chat-8b' } };
    if (p === '/api/models/inference-budget') return budget ?? json({ error: 'no' }, 404);
    if (p === '/api/models/hardware') return hardware ?? json({ error: 'no' }, 404);
    if (p === '/api/engine/devices') return devices ?? json({ error: 'no' }, 404);
    if (p === '/api/models/plan' && method === 'POST') return planHandler ? planHandler(body) : json({ error: 'no' }, 404);
    if (p === '/api/model-manager/card') return json({ error: 'no' }, 404);
    if (p === '/api/model-manager/overview') return { modelsDir: { path: '/models', disk: { free: 400e9 } } };
    if (p === '/api/model-manager/search') return searchHandler ? searchHandler(params) : realSearchAnswer([]);
    if (p === '/api/model-manager/search/repo') return repoHandler ? repoHandler(params.get('repo')) : { repo: params.get('repo'), groups: [], gated: '' };
    if (p === '/api/model-manager/downloads' && method === 'GET') return jobsError ? json({ error: 'down' }, 502) : { jobs };
    if (p === '/api/model-manager/downloads' && method === 'POST') return { queued: [body?.path ?? body?.filename ?? 'x'] };
    if (/^\/api\/model-manager\/downloads\/[^/]+\/cancel$/.test(p)) return { ok: true };
    if (p === '/api/model-manager/sections' && method === 'GET') return sectionsHandler ? sectionsHandler() : { revision: 'r0', unregistered };
    let m;
    if ((m = /^\/api\/model-manager\/sections\/([^/]+)\/safe-defaults$/.exec(p)) && method === 'POST') {
      const name = decodeURIComponent(m[1]);
      onSafeDefaults?.(name);
      return safeDefaultsHandler ? safeDefaultsHandler(name) : { ok: true, section: name };
    }
    if (p === '/api/models/presets/reload' && method === 'POST') return reloadStatus === 200 ? { unloaded: [] } : json({ loaded: ['synth-chat-8b'] }, reloadStatus);
    if (p === '/api/models/autotune/queue') return queue === null ? json({ error: 'no' }, 404) : { items: queue };
    if (p === '/api/models/autotune/untuned') return { models: [], skipped: [], skipsHandTuned: true };
    return undefined;
  };
}

async function mountSearch(d, { fitOnly = false } = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ModelSearch } = await d.ssr('/src/v2/surfaces/EngineGet.tsx');
  await d.mount(d.React.createElement(ModelSearch, { machine: 'MODELHOST', fitOnly, progress: 'tray' }));
  await d.waitFor(() => d.q('[data-hub-search]'), { what: 'search input' });
  await d.settle(80);
}

async function submitSearch(d, q) {
  await d.setValue(d.q('[data-hub-search]'), q);
  await d.act(async () => {
    d.q('[data-hub-search]').form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true }));
  });
  await d.settle(80);
}

test('req 1: search asks trustedOnly=false, marks unknown publishers, and requires one extra yes before downloading them', async () => {
  const seenParams = [];
  const handler = makeFixture({
    searchHandler: (params) => {
      seenParams.push({ q: params.get('q'), trustedOnly: params.get('trustedOnly'), showUnsuitable: params.get('showUnsuitable') });
      return realSearchAnswer([
        { id: 'bartowski/Gemma-4B-GGUF', trusted: true, options: [{ path: 'Gemma-4B-Q4_K_M.gguf', bytes: 2.8e9, quant: 'Q4_K_M', fits: true }] },
        { id: 'community-lab/Whisper-Tiny-GGUF', trusted: false, options: [{ path: 'Whisper-Tiny-Q4_K_M.gguf', bytes: 0.45e9, quant: 'Q4_K_M', fits: true }] },
      ]);
    },
    repoHandler: (repo) => ({
      repo,
      gated: '',
      groups: repo.startsWith('community-lab/')
        ? [group('Q4_K_M', 'Whisper-Tiny-Q4_K_M.gguf', 0.45e9)]
        : [group('Q4_K_M', 'Gemma-4B-Q4_K_M.gguf', 2.8e9)],
    }),
  });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    await mountSearch(d);
    await submitSearch(d, 'whisper');
    await d.waitFor(() => d.q('[data-hub-result="community-lab/Whisper-Tiny-GGUF"]'), { what: 'both results' });
    assert.deepEqual(seenParams, [{ q: 'whisper', trustedOnly: 'false', showUnsuitable: 'true' }], 'asks for all publishers');

    const trustedRow = d.q('[data-hub-result="bartowski/Gemma-4B-GGUF"]');
    const untrustedRow = d.q('[data-hub-result="community-lab/Whisper-Tiny-GGUF"]');
    assert.equal(trustedRow.querySelector('[data-untrusted-publisher]'), null, 'trusted publisher has no untrusted badge');
    assert.equal(textOf(untrustedRow.querySelector('[data-untrusted-publisher]')), 'Not on your trusted list');

    // Expand untrusted repo and click Download -> approve dialog MUST require the extra yes checkbox.
    await d.click(untrustedRow.querySelector('[data-result-button]'));
    await d.waitFor(() => untrustedRow.querySelector('[data-quant-download]'), { what: 'untrusted quant' });
    await d.click(untrustedRow.querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-untrusted]'), { what: 'untrusted warning in approve dialog' });
    assert.match(textOf(d.q('[data-approve-untrusted]')), /community-lab is not on your trusted publisher list/);
    assert.match(textOf(d.q('[data-approve-untrusted]')), /A model file from someone unknown runs on MODELHOST when you use it\./);
    const confirmBtn = d.q('[data-approve-confirm]');
    assert.equal(confirmBtn.disabled, true, 'Download stays disabled until extra yes is ticked');
    assert.equal(posts(d, /\/downloads$/).length, 0);

    // Tick the extra yes -> Download enables and queues the download.
    await d.click(d.q('[data-approve-untrusted-confirm]'));
    await d.waitFor(() => d.q('[data-approve-confirm]').disabled === false, { what: 'enabled confirm' });
    await d.click(d.q('[data-approve-confirm]'));
    await d.waitFor(() => posts(d, /\/downloads$/).length === 1, { what: 'queued untrusted download' });

    // Trusted publisher does NOT ask for the extra yes checkbox.
    await d.click(trustedRow.querySelector('[data-result-button]'));
    await d.waitFor(() => trustedRow.querySelector('[data-quant-download]'), { what: 'trusted quant' });
    await d.click(trustedRow.querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-download]'), { what: 'trusted approve dialog' });
    assert.equal(d.q('[data-approve-untrusted]'), null, 'no extra warning for trusted publisher');
    assert.equal(d.q('[data-approve-confirm]').disabled, false, 'Download immediately enabled for trusted publisher');
  });
});

test('req 1: if a server still hides untrusted results, never say "Nothing found"; say how many were hidden and offer Show all', async () => {
  let calls = 0;
  const handler = makeFixture({
    searchHandler: (params) => {
      calls += 1;
      if (params.get('q') === 'zzznomatch') return realSearchAnswer([], { hiddenUntrusted: 0 });
      if (calls === 1) return realSearchAnswer([], { hiddenUntrusted: 20 });
      return realSearchAnswer([{ id: 'community-lab/Whisper-Tiny-GGUF', trusted: false }]);
    },
  });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    await mountSearch(d);
    await submitSearch(d, 'whisper');
    await d.waitFor(() => d.q('[data-hidden-untrusted]'), { what: 'hidden untrusted notice' });
    assert.equal(d.q('[data-search-none]'), null, 'must NOT say Nothing found when results were hidden');
    assert.match(textOf(d.q('[data-hidden-untrusted]')), /20 results from publishers not on your trusted list were hidden\./);
    await d.click(d.q('[data-show-untrusted]'));
    await d.waitFor(() => d.q('[data-hub-result="community-lab/Whisper-Tiny-GGUF"]'), { what: 'results after Show all' });
    assert.equal(d.q('[data-hidden-untrusted]'), null);

    // Truly nothing found -> shows "Nothing found".
    await submitSearch(d, 'zzznomatch');
    await d.waitFor(() => d.q('[data-search-none]'), { what: 'true empty state' });
    assert.equal(textOf(d.q('[data-search-none]')), 'Nothing found for “zzznomatch”.');
  });
});

test('req 1 + req 2: fitOnly hiding all results says so instead of "Nothing found"; fit NEVER comes from search 6 GB smallestFit', async () => {
  const tenGb = realSearchAnswer([
    { id: 'bartowski/Medium-10G-GGUF', trusted: true, options: [{ path: 'Medium-Q4_K_M.gguf', bytes: 10e9, quant: 'Q4_K_M', fits: false }] },
  ]);
  const huge = realSearchAnswer([
    { id: 'bartowski/Huge-120G-GGUF', trusted: true, options: [{ path: 'Huge-Q4_K_M.gguf', bytes: 120e9, quant: 'Q4_K_M', fits: false }] },
  ]);

  // No hardware reading at all: search says fits:false (3.9 GB budget) AND repo says verdict:'oom'.
  // UI MUST ignore both and show "Not checked yet" (never hiding under fitOnly, never saying Too big).
  await withDom(server, {
    role: 'admin',
    hash: '#/engine/get',
    handler: makeFixture({
      hardware: null,
      devices: null,
      budget: null,
      searchHandler: () => tenGb,
      repoHandler: (repo) => ({ repo, gated: '', groups: [group('Q4_K_M', 'Medium-Q4_K_M.gguf', 10e9, [{ verdict: 'oom' }])] }),
    }),
  }, async (d) => {
    await mountSearch(d, { fitOnly: true });
    await submitSearch(d, 'medium');
    await d.waitFor(() => d.q('[data-hub-result="bartowski/Medium-10G-GGUF"]'), { what: 'unchecked model stays visible under fitOnly' });
    const row = d.q('[data-hub-result="bartowski/Medium-10G-GGUF"]');
    // Older server without PR #4925 `fitVerdict`: nothing is shown on the search result row, and old `fits: false` is ignored.
    assert.equal(row.querySelector('[data-result-fit]'), null);
    assert.equal(row.querySelector('[data-fit-verdict]'), null);

    await d.click(row.querySelector('[data-result-button]'));
    await d.waitFor(() => row.querySelector('[data-quant-row="Q4_K_M"]'), { what: 'opened quant row' });
    const qRow = row.querySelector('[data-quant-row="Q4_K_M"]');
    assert.equal(qRow.querySelector('[data-fit]').getAttribute('data-fit'), 'unknown');
    assert.equal(textOf(qRow.querySelector('[data-fit-chip]')), 'Not checked yet');
  });

  // With real hardware (2x16 GB): 120 GB is genuinely too big -> fitOnly hides it and says so, NEVER "Nothing found".
  await withDom(server, {
    role: 'admin',
    hash: '#/engine/get',
    handler: makeFixture({ searchHandler: () => huge }),
  }, async (d) => {
    await mountSearch(d, { fitOnly: true });
    await submitSearch(d, 'huge');
    await d.waitFor(() => d.q('[data-search-filtered]'), { what: 'filtered-out notice' });
    assert.equal(d.q('[data-search-none]'), null, 'must NOT say Nothing found when fitOnly hid results');
    assert.equal(textOf(d.q('[data-search-filtered]')), '1 result found, but it is too big for MODELHOST.');
  });
});

test('req 3: while a slow search runs, say so, keep previous results with aria-busy, and Stop aborts cleanly', async () => {
  let resolveSlow;
  const handler = makeFixture({
    searchHandler: (params) => {
      if (params.get('q') === 'slow') {
        return new Promise((r) => { resolveSlow = () => r(realSearchAnswer([{ id: 'bartowski/Late-GGUF', trusted: true }])); });
      }
      return realSearchAnswer([{ id: 'bartowski/Gemma-4B-GGUF', trusted: true }]);
    },
  });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    const signals = [];
    const realFetch = global.fetch;
    global.fetch = (input, init = {}) => {
      if (String(input).includes('/search?')) signals.push(init.signal);
      return realFetch(input, init);
    };
    await mountSearch(d);
    await submitSearch(d, 'gemma');
    await d.waitFor(() => d.q('[data-hub-result="bartowski/Gemma-4B-GGUF"]'), { what: 'initial results' });

    await submitSearch(d, 'slow');
    await d.waitFor(() => d.q('[data-searching]') && d.q('[data-search-stop]'), { what: 'searching status + Stop button' });
    assert.match(textOf(d.q('[data-searching]')), /Searching Hugging Face/);
    assert.ok(d.q('[data-hub-result="bartowski/Gemma-4B-GGUF"]'), 'old results stay on screen while searching');
    assert.equal(d.q('ul[aria-busy="true"]') !== null, true, 'list marked aria-busy while searching');

    await d.click(d.q('[data-search-stop]'));
    assert.equal(signals.at(-1).aborted, true, 'Stop aborted the in-flight request');
    assert.equal(d.q('[data-searching]'), null);
    assert.equal(textOf(d.q('[data-search-stopped]')), 'Search stopped.');
    assert.equal(d.q('[role="alert"]'), null, 'stopping a search is not an error');
    assert.ok(d.q('[data-hub-result="bartowski/Gemma-4B-GGUF"]'), 'old results still on screen after Stop');

    // Late answer from the stopped search is ignored.
    resolveSlow?.();
    await d.settle(120);
    assert.equal(d.q('[data-hub-result="bartowski/Late-GGUF"]'), null);
    assert.ok(d.q('[data-hub-result="bartowski/Gemma-4B-GGUF"]'));
  });
});

test('req 4 (pure): downloadErrorKey maps server errors to plain localized keys and never passes raw tracebacks', async () => {
  const { downloadErrorKey } = await server.ssrLoadModule('/src/v2/data/download-errors.ts');
  assert.equal(downloadErrorKey("OSError: [Errno 28] No space left on device: '/models/x.gguf'"), 'ai.dl.errDiskFull');
  assert.equal(downloadErrorKey('HTTP 401 Unauthorized: needs token'), 'ai.dl.errAuth');
  assert.equal(downloadErrorKey('HTTP 403 Forbidden: gated repo'), 'ai.dl.errAuth');
  assert.equal(downloadErrorKey('HTTP 404 Not Found'), 'ai.dl.errNotFound');
  assert.equal(downloadErrorKey('429 Too Many Requests'), 'ai.dl.errRateLimit');
  assert.equal(downloadErrorKey('ReadTimeout: timed out'), 'ai.dl.errTimeout');
  assert.equal(downloadErrorKey('RemoteProtocolError: peer closed connection'), 'ai.dl.errNetwork');
  assert.equal(downloadErrorKey('RuntimeError: downloaded file is 5 bytes, expected 10; discarded it'), 'ai.dl.errSize');
  assert.equal(downloadErrorKey('RuntimeError: refused a redirect from https to http'), 'ai.dl.errRedirect');
  assert.equal(downloadErrorKey('ValueError: download destination is outside the models folder'), 'ai.dl.errWrite');
  assert.equal(downloadErrorKey(null), 'ai.dl.failed');
});

test('req 4 (tray): finished download runs safe-defaults even with autotune queue active, shows failure reasons, handles reload & connection loss', async () => {
  let jobs = [{ id: 'j1', repo: 'community-lab/Whisper-Tiny-GGUF', filename: 'Whisper-Tiny-Q4_K_M.gguf', status: 'downloading', pct: 40, bytes: 0.45e9, downloaded: 0.18e9, error: null }];
  let jobsError = false;
  let reloadStatus = 409;
  const unregistered = [];
  const setups = [];
  let modelEvents = 0;

  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({
      jobs,
      jobsError,
      queue: [], // Real server has /api/models/autotune/queue (array, NOT 404 null!).
      unregistered,
      reloadStatus,
      onSafeDefaults: (name) => setups.push(name),
    })(rel, method, body),
  }, async (d) => {
    d.w.addEventListener('noevia:models-changed', () => { modelEvents += 1; });
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));
    await d.waitFor(() => d.q('[data-tray-job="j1"]'), { what: 'running job' });

    // Connection drops while downloading -> shows alert, keeps job & Cancel button.
    jobsError = true;
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-poll-error]'), { what: 'connection lost alert' });
    assert.match(textOf(d.q('[data-tray-poll-error]')), /Connection lost/);
    assert.ok(d.q('[data-tray-job="j1"] [data-tray-cancel]'), 'Cancel stays available while connection is lost');

    // Connection returns and download finishes; server lists it in unregistered; presets/reload returns 409 (a model is loaded).
    jobsError = false;
    unregistered.push('Whisper-Tiny-Q4_K_M');
    jobs = [{ id: 'j1', repo: 'community-lab/Whisper-Tiny-GGUF', filename: 'Whisper-Tiny-Q4_K_M.gguf', status: 'done', pct: 100, bytes: 0.45e9, downloaded: 0.45e9, error: null }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.includes('Whisper-Tiny-Q4_K_M') && d.q('[data-tray-setup]'), { what: 'safe-defaults ran and surfaced 409 afterUnload notice' });
    assert.match(textOf(d.q('[data-tray-setup]')), /can be used once the loaded models have been unloaded/);
    assert.ok(modelEvents >= 1, 'MODELS_CHANGED fired');

    // Failed download shows plain localized reason (never raw OSError/path) and unfolds on desktop.
    jobs = [{ id: 'j2', repo: 'community-lab/Disk-GGUF', filename: 'Disk-Q4_K_M.gguf', status: 'error', pct: 10, bytes: 5e9, downloaded: 0.5e9, error: "OSError: [Errno 28] No space left on device: '/models/Disk-Q4_K_M.gguf'" }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-job="j2"]'), { what: 'failed job' });
    assert.equal(textOf(d.q('[data-tray-job="j2"] [data-tray-bytes]')), 'Not enough free space on the models disk.');
    assert.doesNotMatch(d.text(), /Errno 28|OSError|\/models\/Disk/);
  });

  // Reload recovery: tray mounts fresh when download is already done and still unregistered on disk.
  const reloadSetups = [];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: makeFixture({
      jobs: [{ id: 'j-done', repo: 'community-lab/Whisper-Tiny-GGUF', filename: 'Whisper-Tiny-Q4_K_M.gguf', status: 'done', pct: 100, bytes: 0.45e9, downloaded: 0.45e9, error: null }],
      unregistered: ['Whisper-Tiny-Q4_K_M'],
      onSafeDefaults: (name) => reloadSetups.push(name),
    }),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => reloadSetups.includes('Whisper-Tiny-Q4_K_M'), { what: 'unregistered finished download registered on reload' });
  });

  // 409 modelsBusy must NOT be treated as 'exists'.
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: makeFixture({
      safeDefaultsHandler: () => json({ error: 'Models are busy', code: 'modelsBusy' }, 409),
    }),
  }, async (d) => {
    const { setUpDownloaded } = await d.ssr('/src/v2/data/engine-api.ts');
    const res = await setUpDownloaded('Busy-Model-Q4_K_M.gguf');
    assert.equal(res, 'busy', '409 modelsBusy must return busy, never exists');
  });
});

test('req 4 (pickers): newly finished model immediately appears in useChatModels and AutoRolesEditor after MODELS_CHANGED', async () => {
  const installed = [
    { name: 'synth-chat-8b', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false },
  ];
  await withDom(server, { role: 'admin', hash: '#/chat', handler: makeFixture({ installed }) }, async (d) => {
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    const { useChatModels } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    const { AutoRolesEditor } = await d.ssr('/src/v2/shell/AutoRolesEditor.tsx');
    const { notifyModelsChanged } = await d.ssr('/src/shared/models-changed.ts');
    let seen = null;
    const Probe = () => { seen = useChatModels(); return null; };
    await d.mount(d.React.createElement(d.React.Fragment, null,
      d.React.createElement(Probe),
      d.React.createElement(AutoRolesEditor)));
    await d.waitFor(() => seen?.models?.length === 1 && d.qa('option').some((o) => o.value === 'synth-chat-8b'), { what: 'initial model in both pickers' });
    assert.equal(seen.models.some((m) => m.name === 'Whisper-Tiny-Q4_K_M'), false);

    installed.push({ name: 'Whisper-Tiny-Q4_K_M', sizeGB: 0.45, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false });
    await d.act(async () => { notifyModelsChanged(); });
    await d.waitFor(
      () => seen?.models?.some((m) => m.name === 'Whisper-Tiny-Q4_K_M') && d.qa('option').some((o) => o.value === 'Whisper-Tiny-Q4_K_M'),
      { what: 'new model appears in both chat picker and role editor without reload' },
    );
  });
});

// ---------- Fix round: all 7 points (and all 5 reviewer probes turned round) ----------

test('fix 1 (probe 1): Tray + Engine RealDownloads watching the same finished download POST safe-defaults ONCE and never show contradictory ready/afterUnload banners', async () => {
  let jobs = [{ id: 'j-dual', repo: 'bartowski/Llama-4-8B-GGUF', filename: 'Llama-4-8B-Q4_K_M.gguf', status: 'downloading', pct: 50, bytes: 5e9, downloaded: 2.5e9, error: null }];
  const unregistered = [];
  let sectionsCalls = 0;
  let safeDefaultsCalls = 0;
  let reloadCalls = 0;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/model-manager/downloads' && method === 'GET') return { jobs };
    if (p === '/api/model-manager/sections' && method === 'GET') { sectionsCalls += 1; return { revision: 'r0', unregistered }; }
    if (/^\/api\/model-manager\/sections\/[^/]+\/safe-defaults$/.test(p) && method === 'POST') {
      safeDefaultsCalls += 1;
      return safeDefaultsCalls === 1 ? { ok: true, section: 'Llama-4-8B-Q4_K_M' } : json({ error: 'already exists' }, 409);
    }
    if (p === '/api/models/presets/reload' && method === 'POST') {
      reloadCalls += 1;
      return json({ loaded: ['synth-chat-8b'] }, 409);
    }
    return makeFixture({ jobs })(rel, method, body);
  };
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(d.React.Fragment, null,
      d.React.createElement(EngineSurface),
      d.React.createElement(DownloadsTray)));
    await d.waitFor(() => d.q('[data-downloads-tray]') && d.text().includes('Llama-4-8B-Q4_K_M.gguf'), { what: 'both watchers mounted and watching j-dual' });

    // Download finishes; server lists it in unregistered; both watchers reconcile on the same window.
    unregistered.push('Llama-4-8B-Q4_K_M');
    jobs = [{ id: 'j-dual', repo: 'bartowski/Llama-4-8B-GGUF', filename: 'Llama-4-8B-Q4_K_M.gguf', status: 'done', pct: 100, bytes: 5e9, downloaded: 5e9, error: null }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-setup]'), { what: 'tray setup notice' });
    await d.settle(200);
    // A second late watcher reconciling AFTER the first settled gets the cached afterUnload notice with ZERO extra requests.
    const { createDownloadWatcher, reconcileDownloads } = await d.ssr('/src/v2/data/download-setup.ts');
    const lateNotices = [];
    reconcileDownloads(jobs, createDownloadWatcher(), { onNotice: (n) => lateNotices.push(n), onChanged: () => {} });
    await d.settle(60);
    assert.equal(lateNotices.length, 1);
    assert.equal(lateNotices[0].key, 'engine.get.setUpLater', 'late watcher gets cached afterUnload notice, never exists');

    assert.equal(sectionsCalls, 1, 'GET sections must run once across both watchers');
    assert.equal(safeDefaultsCalls, 1, 'safe-defaults must be POSTed exactly once across both watchers');
    assert.equal(reloadCalls, 1, 'presets/reload must be POSTed exactly once');
    assert.match(textOf(d.q('[data-tray-setup]')), /can be used once the loaded models have been unloaded/);
    assert.doesNotMatch(d.text(), /ready to use/, 'must never claim ready to use when reload returned 409 afterUnload');
  });
});

test('fix 1: 409 exists alone never claims ready to use unless model is genuinely in /api/models/installed', async () => {
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: makeFixture({
      safeDefaultsHandler: () => json({ error: 'Section already exists.' }, 409),
      installed: [{ name: 'synth-chat-8b', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false }],
    }),
  }, async (d) => {
    const { setUpDownloaded } = await d.ssr('/src/v2/data/engine-api.ts');
    assert.equal(await setUpDownloaded('Not-Loaded-Yet-Q4_K_M.gguf'), 'exists', '409 without being in installed list is plain exists (pending reload), never existsReady');
    const { setUpMessageKey } = await d.ssr('/src/v2/data/download-setup.ts');
    assert.equal(setUpMessageKey('exists').key, 'engine.get.setUpExistsPending', 'plain exists never maps to setUpReady');
    assert.equal(await setUpDownloaded('synth-chat-8b.gguf'), 'existsReady', '409 when genuinely in installed list is existsReady');
  });
});

test('fix 2 (probe 2): multi-part sharded model waits until ALL parts are done, sets up ONCE under part 1; failed/cancelled part = no setup and says so', async () => {
  let jobs = [
    { id: 'sh1', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00001-of-00002.gguf', status: 'downloading', pct: 80, bytes: 20e9, downloaded: 16e9, error: null },
    { id: 'sh2', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00002-of-00002.gguf', status: 'downloading', pct: 30, bytes: 20e9, downloaded: 6e9, error: null },
  ];
  const unregistered = [];
  const setups = [];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs, unregistered, onSafeDefaults: (n) => setups.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    // Part 1 finishes while Part 2 is still downloading -> MUST NOT set up yet.
    jobs = [
      { ...jobs[0], status: 'done', pct: 100, downloaded: 20e9 },
      jobs[1],
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.settle(150);
    assert.deepEqual(setups, [], 'no setup while part 2 is still downloading');

    // Part 2 finishes and server lists Big-70B-Q4_K_M in unregistered -> sets up ONCE, notice names part 1.
    unregistered.push('Big-70B-Q4_K_M');
    jobs = [
      jobs[0],
      { ...jobs[1], status: 'done', pct: 100, downloaded: 20e9 },
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 1 && d.q('[data-tray-setup]'), { what: 'single setup once both shards finish' });
    assert.deepEqual(setups, ['Big-70B-Q4_K_M']);
    assert.match(textOf(d.q('[data-tray-setup]')), /Big-70B-Q4_K_M-00001-of-00002\.gguf/);
    // Another poll does not trigger a second setup.
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.settle(120);
    assert.equal(setups.length, 1);
  });

  // Failed/cancelled part -> NO setup and says clearly it was not set up.
  const failedSetups = [];
  let failJobs = [
    { id: 'f1', repo: 'bartowski/Half-70B-GGUF', filename: 'Half-70B-Q4_K_M-00001-of-00002.gguf', status: 'downloading', pct: 90, bytes: 20e9, downloaded: 18e9, error: null },
    { id: 'f2', repo: 'bartowski/Half-70B-GGUF', filename: 'Half-70B-Q4_K_M-00002-of-00002.gguf', status: 'downloading', pct: 10, bytes: 20e9, downloaded: 2e9, error: null },
  ];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs: failJobs, onSafeDefaults: (n) => failedSetups.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    failJobs = [
      { ...failJobs[0], status: 'done', pct: 100, downloaded: 20e9 },
      { ...failJobs[1], status: 'canceled', pct: 10, downloaded: 2e9 },
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-setup]'), { what: 'incomplete parts notice' });
    assert.deepEqual(failedSetups, [], 'cancelled part prevents setup');
    assert.match(textOf(d.q('[data-tray-setup]')), /was not set up because one of its parts did not finish/);
  });
});

test('fix 3 (probe 3 + round-2 probe 4): server-aligned helper name rule (no-mtp/no-draft negated, 2 GiB cap on draft/mtp/eagle, mmproj always companion); non-unregistered helper never sets up', async () => {
  const { isAlwaysCompanion, isHelperDownloadName, isModelFile } = await server.ssrLoadModule('/src/v2/data/hf-paste.ts');
  for (const helper of [
    'mmproj-F16.gguf',
    'Qwen4-35B-A3B-DFlash2-tap1-Q8_0.gguf',
    'dspark-Inkling-2-Mini-Q8_0.gguf',
    'mtp-Qwen3.8-Flash-Next-Q4_K_M.gguf',
    'vision-projector-F16.gguf',
    'control-vector-Q8_0.gguf',
    'honest-steering-vector-Q8_0.gguf',
    'model-imatrix.gguf',
  ]) {
    assert.equal(isHelperDownloadName(helper, 1e9), true, `${helper} must match helper name rule`);
    assert.equal(isModelFile(helper, 1e9), false, `${helper} is not a standalone model`);
  }
  assert.equal(isAlwaysCompanion('mmproj-BF16.gguf'), true);
  assert.equal(isAlwaysCompanion('model-imatrix.gguf'), true);
  // Real chat models negated (no-mtp / no-draft) or > 2 GiB (Eagle / MTP / Draft) MUST NOT be misclassified as helpers.
  assert.equal(isHelperDownloadName('Qwen3.5-35B-A3B-no-mtp-Q4_K_M.gguf', null), false);
  assert.equal(isHelperDownloadName('GLM-4.7-no_draft-Q4_K_M.gguf', null), false);
  assert.equal(isHelperDownloadName('RWKV-5-Eagle-7B-Q4_K_M.gguf', 4.5e9), false);
  assert.equal(isHelperDownloadName('Qwen3-80B-A3B-MTP-Q4_K_M.gguf', 45e9), false);
  assert.equal(isHelperDownloadName('Draft-Writer-7B-Q4_K_M.gguf', 4.5e9), false);
  assert.equal(isModelFile('Qwen3-8B-Q4_K_M.gguf', 5e9), true);

  // DOM check: finishing a DFlash2 drafter (server omits from unregistered) sends ZERO safe-defaults and shows plain helper notice.
  const setups = [];
  let jobs = [{ id: 'h1', repo: 'owner/drafter', filename: 'Qwen4-35B-A3B-DFlash2-tap1-Q8_0.gguf', status: 'downloading', pct: 50, bytes: 1e9, downloaded: 0.5e9, error: null }];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs, unregistered: [], onSafeDefaults: (n) => setups.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    jobs = [{ ...jobs[0], status: 'done', pct: 100, downloaded: 1e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-setup]'), { what: 'helper downloaded notice' });
    assert.deepEqual(setups, [], 'drafter helper must NEVER POST safe-defaults');
    assert.match(textOf(d.q('[data-tray-setup]')), /finished downloading\. It is a helper file, not a standalone chat model\./);
    assert.doesNotMatch(d.text(), /ready to use/);
  });
});

test('fix 4 + fix 5 (probe 4): cold pasted repo, unverified search answer, and direct URL all mark publisher honestly, state the machine risk, and require second yes', async () => {
  const handler = makeFixture({
    searchHandler: () => ({
      // Server omitted `trusted` field entirely -> unknown trust state, NOT "not on your trusted list".
      results: [{ id: 'some-org/Mystery-4B-GGUF', downloads: 50, options: [{ path: 'Mystery-4B-Q4_K_M.gguf', bytes: 2.5e9, quant: 'Q4_K_M' }], downloaded: [] }],
    }),
    repoHandler: (repo) => ({
      repo,
      gated: '',
      groups: [group('Q4_K_M', 'Mystery-Q4_K_M.gguf', 2.5e9)],
    }),
  });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    await mountSearch(d);
    // 1. Cold paste before any search -> "Publisher not verified" (NOT "Not on your trusted list"), dialog states risk & blocks Download until checked.
    await submitSearch(d, 'https://huggingface.co/random-stranger/Mystery-7B-GGUF');
    await d.waitFor(() => d.q('[data-hub-result="random-stranger/Mystery-7B-GGUF"] [data-quant-download]'), { what: 'cold pasted repo' });
    const row = d.q('[data-hub-result="random-stranger/Mystery-7B-GGUF"]');
    assert.equal(textOf(row.querySelector('[data-untrusted-publisher]')), 'Publisher not verified');
    assert.doesNotMatch(textOf(row), /Not on your trusted list/, 'must not claim not on your list when unknown');

    await d.click(row.querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-untrusted="unknown"]'), { what: 'unverified approve dialog' });
    const dlgText = textOf(d.q('[data-approve-untrusted="unknown"]'));
    assert.match(dlgText, /Could not verify whether random-stranger is on your trusted list/);
    assert.match(dlgText, /A model file from someone unknown runs on MODELHOST when you use it\./);
    assert.equal(d.q('[data-approve-confirm]').disabled, true, 'cold pasted repo must disable Download until second yes');
    await d.click(d.q('[data-approve-untrusted-confirm]'));
    assert.equal(d.q('[data-approve-confirm]').disabled, false);
    await d.click(d.byText('[data-approve-download] button', 'Cancel'));
    await d.settle(80);

    // 2. Search where server omitted `trusted` -> also marked "Publisher not verified" and requires second yes.
    await submitSearch(d, 'mystery');
    await d.waitFor(() => d.q('[data-hub-result="some-org/Mystery-4B-GGUF"]'), { what: 'unverified search row' });
    assert.equal(textOf(d.q('[data-hub-result="some-org/Mystery-4B-GGUF"] [data-untrusted-publisher]')), 'Publisher not verified');

    // 3. Direct URL paste -> also states machine risk and requires second yes.
    await submitSearch(d, 'https://files.example.net/models/tiny-Q4_0.gguf');
    await d.waitFor(() => d.q('[data-approve-untrusted="unknown"]'), { what: 'direct url second yes' });
    assert.match(textOf(d.q('[data-approve-untrusted="unknown"]')), /A model file from someone unknown runs on MODELHOST when you use it\./);
    assert.equal(d.q('[data-approve-confirm]').disabled, true);
  });
});

test('fix 6 (probe 5): downloadErrorKey puts 404 and disk full before token (tokenizer_config.json is never misread as auth)', async () => {
  const { downloadErrorKey } = await server.ssrLoadModule('/src/v2/data/download-errors.ts');
  assert.equal(downloadErrorKey('404 Not Found: tokenizer_config.json'), 'ai.dl.errNotFound');
  assert.equal(downloadErrorKey("OSError: [Errno 28] No space left on device: '/models/tokenizer_config.json'"), 'ai.dl.errDiskFull');
  assert.equal(downloadErrorKey('ReadTimeout: timed out fetching tokenizer.gguf'), 'ai.dl.errTimeout');
  assert.equal(downloadErrorKey('HTTP 401 Unauthorized: needs a Hugging Face token'), 'ai.dl.errAuth');
});

test('fix 7: 401/403 stops polling without saying "Still checking downloads…", and useChatModels keeps last list on transient error', async () => {
  let jobs = [{ id: 'j403', repo: 'bartowski/x', filename: 'x-Q4_K_M.gguf', status: 'downloading', pct: 20, bytes: 4e9, downloaded: 0.8e9, error: null }];
  let deny = false;
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => {
      if (rel.split('?')[0] === '/api/model-manager/downloads' && method === 'GET' && deny) return json({ error: 'Administrator access is required.' }, 403);
      return makeFixture({ jobs })(rel, method, body);
    },
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));
    await d.waitFor(() => d.q('[data-tray-job="j403"]'), { what: 'running job' });

    deny = true;
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-poll-error]'), { what: '403 stopped banner' });
    const msg = textOf(d.q('[data-tray-poll-error]'));
    assert.match(msg, /Could not read downloads/);
    assert.doesNotMatch(msg, /Still checking downloads/, 'must not say Still checking once 401/403 stops polling');
  });

  // useChatModels keeps the previous list on a transient MODELS_CHANGED re-fetch error.
  let failInstalled = false;
  const installed = [{ name: 'synth-chat-8b', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false }];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => {
      if (rel.split('?')[0] === '/api/models/installed' && failInstalled) return json({ error: 'temporary 502' }, 502);
      return makeFixture({ installed })(rel, method, body);
    },
  }, async (d) => {
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    const { useChatModels } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    const { notifyModelsChanged } = await d.ssr('/src/shared/models-changed.ts');
    let seen = null;
    const Probe = () => { seen = useChatModels(); return null; };
    await d.mount(d.React.createElement(Probe));
    await d.waitFor(() => seen?.models?.length === 1, { what: 'initial chat model loaded' });

    failInstalled = true;
    await d.act(async () => { notifyModelsChanged(); });
    await d.settle(120);
    assert.deepEqual(seen.models.map((m) => m.name), ['synth-chat-8b'], 'transient error keeps previous model list');
  });
});


// ---------- Fix round 2: server-driven unregistered setup + all 6 Round-2 probes turned round ----------

test('round 2 (probe 1): single-file old failure/cancel never blocks a good retry or says "one of its parts did not finish"; old done + new cancel stays quiet', async () => {
  const setups = [];
  const unregistered = [];
  let jobs = [
    { id: 'old-fail', repo: 'bartowski/Llama-4-8B-GGUF', filename: 'Llama-4-8B-Q4_K_M.gguf', status: 'error', pct: 20, bytes: 5e9, downloaded: 1e9, error: 'ReadTimeout', startedAt: 100, completedAt: 105 },
    { id: 'retry-ok', repo: 'bartowski/Llama-4-8B-GGUF', filename: 'Llama-4-8B-Q4_K_M.gguf', status: 'downloading', pct: 60, bytes: 5e9, downloaded: 3e9, error: null, startedAt: 200, completedAt: null },
  ];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs, unregistered, onSafeDefaults: (n) => setups.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    unregistered.push('Llama-4-8B-Q4_K_M');
    jobs = [
      jobs[0],
      { ...jobs[1], status: 'done', pct: 100, downloaded: 5e9, completedAt: 210 },
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 1 && d.q('[data-tray-setup]'), { what: 'retry sets up cleanly' });
    assert.deepEqual(setups, ['Llama-4-8B-Q4_K_M']);
    assert.match(textOf(d.q('[data-tray-setup]')), /Llama-4-8B-Q4_K_M\.gguf finished downloading and is ready to use/);
    assert.doesNotMatch(d.text(), /one of its parts did not finish/);
  });

  // Also works without timestamps, even when old-fail is placed AFTER retry-ok in the array, AND old-done + new-cancel never claims incomplete parts.
  const setupsNoTs = [];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: makeFixture({ unregistered: ['NoTs-Q4_K_M'], onSafeDefaults: (n) => setupsNoTs.push(n) }),
  }, async (d) => {
    const { createDownloadWatcher, reconcileDownloads } = await d.ssr('/src/v2/data/download-setup.ts');
    const w = createDownloadWatcher();
    const notices = [];
    reconcileDownloads([
      { id: 'r-ok', repo: 'a/b', filename: 'NoTs-Q4_K_M.gguf', status: 'done', pct: 100, speedH: '', etaH: '', bytes: 4e9, done: 4e9, error: null },
      { id: 'r-old', repo: 'a/b', filename: 'NoTs-Q4_K_M.gguf', status: 'error', pct: 10, speedH: '', etaH: '', bytes: 4e9, done: 0.4e9, error: 'err' },
    ], w, { onNotice: (n) => notices.push(n), onChanged: () => {} });
    await d.waitFor(() => setupsNoTs.length === 1 && notices.length === 1, { what: 'done beats error even without timestamps' });
    assert.equal(notices[0].key, 'engine.get.setUpReady');

    // Old done + watched new cancel on a single-file model -> 0 setup, NO "parts did not finish".
    const notices2 = [];
    reconcileDownloads([
      { id: 's-old', repo: 'a/b', filename: 'Single-Q4_K_M.gguf', status: 'done', pct: 100, speedH: '', etaH: '', bytes: 4e9, done: 4e9, error: null, completedAt: 100 },
      { id: 's-new', repo: 'a/b', filename: 'Single-Q4_K_M.gguf', status: 'downloading', pct: 20, speedH: '', etaH: '', bytes: 4e9, done: 0.8e9, error: null, startedAt: 200 },
    ], w, { onNotice: (n) => notices2.push(n), onChanged: () => {} });
    reconcileDownloads([
      { id: 's-old', repo: 'a/b', filename: 'Single-Q4_K_M.gguf', status: 'done', pct: 100, speedH: '', etaH: '', bytes: 4e9, done: 4e9, error: null, completedAt: 100 },
      { id: 's-new', repo: 'a/b', filename: 'Single-Q4_K_M.gguf', status: 'canceled', pct: 20, speedH: '', etaH: '', bytes: 4e9, done: 0.8e9, error: null, startedAt: 200, completedAt: 205 },
    ], w, { onNotice: (n) => notices2.push(n), onChanged: () => {} });
    await d.settle(80);
    assert.deepEqual(notices2, [], 'single-file cancel after old done must never claim incomplete parts');
  });
});

test('round 2 (probe 2): multi-part shard 2 fails, then shard 2 retry succeeds -> sets up ONCE under part 1', async () => {
  const setups = [];
  const unregistered = [];
  let jobs = [
    { id: 'sh-1', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00001-of-00002.gguf', status: 'done', pct: 100, bytes: 20e9, downloaded: 20e9, error: null, completedAt: 100 },
    { id: 'sh-2-fail', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00002-of-00002.gguf', status: 'downloading', pct: 20, bytes: 20e9, downloaded: 4e9, error: null, startedAt: 105 },
  ];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs, unregistered, onSafeDefaults: (n) => setups.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    // Shard 2 fails -> no setup, shows incomplete parts notice.
    jobs = [
      jobs[0],
      { ...jobs[1], status: 'error', error: 'RemoteProtocolError', completedAt: 110 },
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-setup]'), { what: 'incomplete parts notice' });
    assert.deepEqual(setups, []);
    assert.match(textOf(d.q('[data-tray-setup]')), /one of its parts did not finish/);

    // User retries shard 2 -> downloading, then done; old sh-2-fail stays in /downloads!
    jobs = [
      ...jobs,
      { id: 'sh-2-ok', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00002-of-00002.gguf', status: 'downloading', pct: 50, bytes: 20e9, downloaded: 10e9, error: null, startedAt: 200 },
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.settle(80);
    unregistered.push('Big-70B-Q4_K_M');
    jobs = [
      jobs[0],
      jobs[1],
      { ...jobs[2], status: 'done', pct: 100, downloaded: 20e9, completedAt: 220 },
    ];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 1, { what: 'shard 2 retry unblocks setup' });
    assert.deepEqual(setups, ['Big-70B-Q4_K_M']);
    assert.match(textOf(d.q('[data-tray-setup]')), /Big-70B-Q4_K_M-00001-of-00002\.gguf finished downloading and is ready to use/);
  });
});

test('round 2 (probe 3): remove model + re-download (even reusing job id) forgets dealt-with entry and sets up again', async () => {
  const setups = [];
  let unregistered = [];
  let jobs = [{ id: 'j-reuse', repo: 'bartowski/Llama-4-8B-GGUF', filename: 'Llama-4-8B-Q4_K_M.gguf', status: 'downloading', pct: 50, bytes: 5e9, downloaded: 2.5e9, error: null }];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs, unregistered, onSafeDefaults: (n) => setups.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    const { deleteModel } = await d.ssr('/src/v2/data/engine-admin.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    // First download finishes -> sets up once.
    unregistered = ['Llama-4-8B-Q4_K_M'];
    jobs = [{ ...jobs[0], status: 'done', pct: 100, downloaded: 5e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 1, { what: 'first setup' });

    // Remove the model via deleteModel -> forgets dealt-with attempt for Llama-4-8B-Q4_K_M.
    await deleteModel({ name: 'Llama-4-8B-Q4_K_M', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false }, 'normal', undefined, true);

    // Re-download with the SAME job id -> sets up a second time!
    jobs = [{ ...jobs[0], status: 'downloading', pct: 30, downloaded: 1.5e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.settle(60);
    jobs = [{ ...jobs[0], status: 'done', pct: 100, downloaded: 5e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 2, { what: 're-download with reused id sets up again' });
    assert.deepEqual(setups, ['Llama-4-8B-Q4_K_M', 'Llama-4-8B-Q4_K_M']);

    // Also: deleteModel alone allows a fast re-download that is already done on next poll to set up again!
    await deleteModel({ name: 'Llama-4-8B-Q4_K_M', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false }, 'normal', undefined, true);
    jobs = [{ ...jobs[0], status: 'done', pct: 100, downloaded: 5e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 3, { what: 'deleteModel alone clears handled memory' });
  });
});

test('round 2 (probe 4): server unregistered sets up real models named no-mtp/Eagle/MTP/Draft; non-unregistered never guesses ready unless installed', async () => {
  const setups = [];
  const unregistered = ['Qwen3.5-35B-A3B-no-mtp-Q4_K_M', 'RWKV-5-Eagle-7B-Q4_K_M', 'mmproj-BF16'];
  const installed = [
    { name: 'Already-Installed-Q4_K_M', sizeGB: 5, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false },
  ];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: makeFixture({ unregistered, installed, onSafeDefaults: (n) => setups.push(n) }),
  }, async (d) => {
    const { createDownloadWatcher, reconcileDownloads } = await d.ssr('/src/v2/data/download-setup.ts');
    const w = createDownloadWatcher();
    const notices = [];
    const job = (id, filename, status, bytes) => ({ id, repo: 'org/repo', filename, status, pct: status === 'done' ? 100 : 50, speedH: '', etaH: '', bytes, done: bytes, error: null });

    // Start watching 5 files: 2 real chat models (in unregistered), 1 mmproj (must stay companion), 1 already-installed, 1 plain non-unregistered non-installed.
    const running = [
      job('m1', 'Qwen3.5-35B-A3B-no-mtp-Q4_K_M.gguf', 'downloading', 20e9),
      job('m2', 'RWKV-5-Eagle-7B-Q4_K_M.gguf', 'downloading', 4.5e9),
      job('m3', 'mmproj-BF16.gguf', 'downloading', 0.8e9),
      job('m4', 'Already-Installed-Q4_K_M.gguf', 'downloading', 5e9),
      job('m5', 'Unknown-Not-Listed-Q4_K_M.gguf', 'downloading', 5e9),
    ];
    reconcileDownloads(running, w, { onNotice: (n) => notices.push(n), onChanged: () => {} });
    reconcileDownloads(running.map((j) => ({ ...j, status: 'done', pct: 100 })), w, { onNotice: (n) => notices.push(n), onChanged: () => {} });

    await d.waitFor(() => notices.length === 5, { what: 'all 5 notices delivered' });
    assert.deepEqual(setups.sort(), ['Qwen3.5-35B-A3B-no-mtp-Q4_K_M', 'RWKV-5-Eagle-7B-Q4_K_M'], 'real models in unregistered set up; mmproj & non-unregistered never set up');
    const byName = Object.fromEntries(notices.map((n) => [n.name, n.key]));
    assert.equal(byName['Qwen3.5-35B-A3B-no-mtp-Q4_K_M.gguf'], 'engine.get.setUpReady');
    assert.equal(byName['RWKV-5-Eagle-7B-Q4_K_M.gguf'], 'engine.get.setUpReady');
    assert.equal(byName['mmproj-BF16.gguf'], 'engine.get.helperDownloaded', 'mmproj always stays a helper');
    assert.equal(byName['Already-Installed-Q4_K_M.gguf'], 'engine.get.setUpReady', 'confirmed in installed list -> ready to use');
    assert.equal(byName['Unknown-Not-Listed-Q4_K_M.gguf'], 'engine.get.downloadedOnly', 'not in unregistered and not in installed -> plain downloaded, NEVER ready on a guess');
  });
});

test('round 2 (probe 5): reload with part 1 aged out of /downloads uses server unregistered to decide setup', async () => {
  // Case A: part 1 is on disk so server lists section in unregistered -> sets up once when part 2 finishes.
  const setupsA = [];
  let jobsA = [{ id: 'sh-2', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00002-of-00002.gguf', status: 'downloading', pct: 80, bytes: 20e9, downloaded: 16e9, error: null }];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs: jobsA, unregistered: ['Big-70B-Q4_K_M'], onSafeDefaults: (n) => setupsA.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    jobsA = [{ ...jobsA[0], status: 'done', pct: 100, downloaded: 20e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setupsA.length === 1 && d.q('[data-tray-setup]'), { what: 'part 2 finishes and sets up via unregistered' });
    assert.deepEqual(setupsA, ['Big-70B-Q4_K_M']);
    assert.match(textOf(d.q('[data-tray-setup]')), /finished downloading and is ready to use/);
  });

  // Case B: part 1 is NOT on disk so server omits section from unregistered -> 0 setup, plain downloaded notice (never ready).
  const setupsB = [];
  let jobsB = [{ id: 'sh-2', repo: 'bartowski/Big-70B-GGUF', filename: 'Big-70B-Q4_K_M-00002-of-00002.gguf', status: 'downloading', pct: 80, bytes: 20e9, downloaded: 16e9, error: null }];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({ jobs: jobsB, unregistered: [], onSafeDefaults: (n) => setupsB.push(n) })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    jobsB = [{ ...jobsB[0], status: 'done', pct: 100, downloaded: 20e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-setup]'), { what: 'plain downloaded notice' });
    assert.deepEqual(setupsB, []);
    assert.equal(textOf(d.q('[data-tray-setup]')), 'Big-70B-Q4_K_M-00002-of-00002.gguf finished downloading.');
  });
});

test('round 2: when GET sections (unregistered) fails once, says it could not be checked, does not mark dealt with, and retries on next change', async () => {
  const setups = [];
  let failSections = true;
  let jobs = [{ id: 'j-unreg', repo: 'bartowski/Retry-Check-GGUF', filename: 'Retry-Check-Q4_K_M.gguf', status: 'downloading', pct: 70, bytes: 4e9, downloaded: 2.8e9, error: null }];
  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({
      jobs,
      sectionsHandler: () => (failSections ? json({ error: 'busy' }, 503) : { revision: 'r1', unregistered: ['Retry-Check-Q4_K_M'] }),
      onSafeDefaults: (n) => setups.push(n),
    })(rel, method, body),
  }, async (d) => {
    const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
    const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(DownloadsTray));
    await d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'tray' });
    await d.click(d.q('[data-tray-toggle]'));

    // Download finishes while GET /sections fails -> says could not be checked, 0 setup, NOT dealt with.
    jobs = [{ ...jobs[0], status: 'done', pct: 100, downloaded: 4e9 }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => d.q('[data-tray-setup]') && /could not be checked right now/.test(textOf(d.q('[data-tray-setup]'))), { what: 'check failed notice' });
    assert.deepEqual(setups, []);

    // Next update: GET /sections recovers -> retries automatically and sets up ONCE!
    failSections = false;
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.length === 1 && /ready to use/.test(textOf(d.q('[data-tray-setup]'))), { what: 'recovered check sets up model' });
    assert.deepEqual(setups, ['Retry-Check-Q4_K_M']);
  });
});

// Round 3: the shared function itself, update by update. `sections` answers GET sections; `steps.update(jobs)` is one reading of the download list by one watcher.
async function reconciling(sections, fn, installed = []) {
  const setups = [], notices = []; let asked = 0;
  await withDom(server, { role: 'admin', hash: '#/chat', handler: (rel, method, body) => {
    if (method === 'GET' && /^\/api\/model-manager\/sections(\?|$)/.test(rel)) { asked += 1; return sections(asked); }
    if (rel === '/api/models/installed') return installed;
    return makeFixture({ jobs: [], onSafeDefaults: (n) => setups.push(n) })(rel, method, body);
  } }, async (d) => {
    const m = await d.ssr('/src/v2/data/download-setup.ts'), watcher = m.createDownloadWatcher();
    const update = (jobs, who = watcher) => m.reconcileDownloads(jobs, who, { onNotice: (n) => notices.push(n), onChanged: () => {} });
    await fn({ d, m, update, setups, notices, asked: () => asked, says: () => notices.map((n) => `${n.name} ${n.key.split('.').at(-1)}`) });
  });
}
const job = (id, name, status, x = {}) => ({ id, repo: 'pub/x', filename: `${name}.gguf`, status, error: null, pct: 0, speedH: '', etaH: '', bytes: 4e9, done: 0, ...x });
const held = () => { let open; const wait = new Promise((r) => { open = r; }); return { wait, open }; };

test('round 3: a file that finishes while the list is being read for another one gets a reading of its own', async () => {
  const slow = held();
  await reconciling((n) => (n === 1 ? slow.wait.then(() => ({ unregistered: ['Alpha-Q4'] })) : { unregistered: ['Alpha-Q4', 'Beta-Q4'] }), async (t) => {
    t.update([job('a', 'Alpha-Q4', 'downloading'), job('b', 'Beta-Q4', 'downloading')]);
    t.update([job('a', 'Alpha-Q4', 'done'), job('b', 'Beta-Q4', 'downloading')]); await t.d.settle(20);
    t.update([job('a', 'Alpha-Q4', 'done'), job('b', 'Beta-Q4', 'done')]); await t.d.settle(20); slow.open();
    await t.d.waitFor(() => t.setups.length === 2); await t.d.settle(50); assert.deepEqual([...t.setups].sort(), ['Alpha-Q4', 'Beta-Q4']); assert.equal(t.asked(), 2);
  });
  await reconciling(() => ({ unregistered: [] }), async (t) => { t.update(['A', 'B', 'C', 'D'].map((n) => job(n, `${n}-Q4`, 'done'))); await t.d.settle(50); assert.equal(t.asked(), 1, 'what was finished already is one question'); });
});

test('round 3: the list cannot be read for long: asked again ever later, said once, and set up in the end', async () => {
  let down = true; const realNow = performance.now.bind(performance); let ahead = 0;
  await reconciling(() => (down ? json({ error: 'x' }, 503) : { unregistered: ['Gamma-Q4'] }), async (t) => {
    const list = (pct) => [job('g', 'Gamma-Q4', 'done'), job('big', 'Big-Q4', 'downloading', { pct })];
    t.update([job('g', 'Gamma-Q4', 'downloading'), job('big', 'Big-Q4', 'downloading')]);
    try {
      performance.now = () => realNow() + ahead;
      for (let i = 1; i <= 8; i += 1) { t.update(list(i)); await t.d.settle(20); }
      assert.equal(t.asked(), 2, 'at once with the next update, then not every two seconds'); assert.deepEqual(t.says(), ['Gamma-Q4.gguf setUpCheckFailed']);
      down = false; ahead = 11_000; t.update(list(50)); await t.d.waitFor(() => t.setups.length === 1); await t.d.settle(50);
      assert.deepEqual(t.says(), ['Gamma-Q4.gguf setUpCheckFailed', 'Gamma-Q4.gguf setUpReady']); t.update(list(60)); await t.d.settle(20); assert.equal(t.asked(), 3);
    } finally { delete performance.now; }
  });
});

test('round 3: removed while the list is being read, or while it is set up: nothing more is done or said', async () => {
  const slow = held();
  await reconciling(() => slow.wait.then(() => ({ unregistered: ['Gone-Q4'] })), async (t) => {
    t.update([job('x', 'Gone-Q4', 'downloading')]); t.update([job('x', 'Gone-Q4', 'done')]); await t.d.settle(20);
    t.m.forgetDownloadSetup('Gone-Q4'); slow.open(); await t.d.settle(80); assert.deepEqual([t.setups, t.says()], [[], []]);
  });
  const listing = held();
  await reconciling(() => ({ unregistered: [] }), async (t) => {
    t.update([job('y', 'Late-Q4', 'downloading')]); t.update([job('y', 'Late-Q4', 'done')]); await t.d.waitFor(() => t.d.requests.some((r) => r.url === '/api/models/installed'));
    t.m.forgetDownloadSetup('Late-Q4'); listing.open(); await t.d.settle(80); assert.deepEqual(t.says(), []);
  }, listing.wait.then(() => [{ name: 'Late-Q4', sizeGB: 4, loaded: false, labels: [], maxContext: null, suggested: false }]));
});

test('round 3: jobs without any time: the attempt that began last counts, in every later update too', async () => {
  await reconciling(() => ({ unregistered: ['Parts-Q4'] }), async (t) => {
    const p = (n) => `Parts-Q4-0000${n}-of-00002`, one = job('p1', p(1), 'done'), old = job('p2-old', p(2), 'done');
    t.update([one, old, job('p2-new', p(2), 'downloading')]);
    for (let i = 0; i < 4; i += 1) { t.update([one, old, job('p2-new', p(2), 'error')]); await t.d.settle(20); }
    assert.deepEqual([t.setups, t.says()], [[], ['Parts-Q4 partsIncomplete']]);
    t.update([one, old, job('p2-new', p(2), 'error'), job('p2-third', p(2), 'downloading')]); t.update([one, old, job('p2-new', p(2), 'error'), job('p2-third', p(2), 'done')]);
    await t.d.waitFor(() => t.setups.length === 1); assert.deepEqual(t.setups, ['Parts-Q4']);
  });
});

test('round 4: a good try nobody watched beats an older failed one; the list failing is said once by each of two watchers, also when one is slower', async () => {
  await reconciling(() => ({ unregistered: ['Delta-Q4'] }), async (t) => {
    t.update([job('f', 'Delta-Q4', 'downloading')]); t.update([job('f', 'Delta-Q4', 'error')]); await t.d.settle(20); assert.deepEqual(t.setups, []);
    t.update([job('f', 'Delta-Q4', 'error'), job('ok', 'Delta-Q4', 'done')]); await t.d.waitFor(() => t.setups.length === 1);
  });
  await reconciling(() => json({ error: 'x' }, 503), async (t) => {
    const other = t.m.createDownloadWatcher(), told = [], second = (jobs) => t.m.reconcileDownloads(jobs, other, { onNotice: (n) => told.push(n.key), onChanged: () => {} });
    t.update([job('e', 'Eps-Q4', 'downloading')]); second([job('e', 'Eps-Q4', 'downloading')]); const done = [job('e', 'Eps-Q4', 'done')];
    t.update(done); await t.d.settle(20); second(done); await t.d.settle(20); assert.equal(t.asked(), 1, 'the second one shares the answer'); assert.deepEqual([t.says().length, told.length], [1, 1]);
    for (let i = 0; i < 4; i += 1) { t.update(done); await t.d.settle(20); second(done); await t.d.settle(20); } assert.deepEqual([t.says().length, told.length, t.asked()], [1, 1, 2]);
  });
  await reconciling(() => json({ error: 'x' }, 503), async (t) => {
    const late = t.m.createDownloadWatcher(), told = []; t.update([job('z', 'Zeta-Q4', 'downloading')]); const done = [job('z', 'Zeta-Q4', 'done')];
    for (let i = 0; i < 3; i += 1) { t.update(done); await t.d.settle(20); } t.m.reconcileDownloads(done, late, { onNotice: (n) => told.push(n.key), onChanged: () => {} }); await t.d.settle(20); assert.equal(told.length, 1, 'also one that only came after the second try');
  });
});

// ---------- Models simpler (Items 1 & 2): one suggested version + counted fold, and PR #4925 fitVerdict ----------

test('models-simpler (pure): parseFitVerdict, resultFitVerdict and sharded option matching handle all valid, missing and unknown cases', async () => {
  const { parseFitVerdict, resultFitVerdict, findMatchingOption, findMatchingChoice } = await server.ssrLoadModule('/src/v2/data/model-catalog.ts');
  assert.deepEqual(parseFitVerdict({ fitVerdict: 'beside' }, 'fitVerdict'), { state: 'known', verdict: 'beside' });
  assert.deepEqual(parseFitVerdict({ fitVerdict: 'instead' }, 'fitVerdict'), { state: 'known', verdict: 'instead' });
  assert.deepEqual(parseFitVerdict({ fitVerdict: 'does_not_fit' }, 'fitVerdict'), { state: 'known', verdict: 'does_not_fit' });
  assert.deepEqual(parseFitVerdict({ fitVerdict: null }, 'fitVerdict'), { state: 'known', verdict: 'unknown' });
  assert.deepEqual(parseFitVerdict({}, 'fitVerdict'), { state: 'absent' });
  for (const bad of ['maybe', '', 'fits', 'tight', 123, true, undefined]) {
    assert.deepEqual(parseFitVerdict({ fitVerdict: bad }, 'fitVerdict'), { state: 'invalid' }, `rejects ${String(bad)}`);
  }
  // Result-level verdict: best wins, invalid best blocks fallback to smallestFitVerdict, absent falls back to smallestFitVerdict only for "too big" and "not checked".
  assert.equal(resultFitVerdict({ suggested: { path: 'a.gguf', quant: 'Q4', bytes: 1, fitVerdict: { state: 'known', verdict: 'beside' } }, smallestFitVerdict: { state: 'known', verdict: 'instead' } }), 'beside');
  assert.equal(resultFitVerdict({ suggested: { path: 'a.gguf', quant: 'Q4', bytes: 1, fitVerdict: { state: 'invalid' } }, smallestFitVerdict: { state: 'known', verdict: 'beside' } }), null);
  assert.equal(resultFitVerdict({ suggested: null, smallestFitVerdict: { state: 'known', verdict: 'does_not_fit' } }), 'does_not_fit');
  assert.equal(resultFitVerdict({ suggested: null, smallestFitVerdict: { state: 'absent' } }), null);
  // That the smallest one fits says nothing about the others: the row stays quiet, with and without a suggested version.
  for (const verdict of ['beside', 'instead']) for (const suggested of [null, { path: 'a.gguf', quant: 'Q4', bytes: 1, fitVerdict: { state: 'absent' } }]) assert.equal(resultFitVerdict({ suggested, smallestFitVerdict: { state: 'known', verdict } }), null);
  // Sharded path matching: discover.rs strips `-00001-of-00002` while search/repo keeps it.
  const shardChoice = { path: 'Q4_K_M/Synth-70B-Q4_K_M-00001-of-00002.gguf', shardBase: 'Q4_K_M/Synth-70B-Q4_K_M' };
  const opt = { path: 'Q4_K_M/Synth-70B-Q4_K_M.gguf' };
  assert.equal(findMatchingOption(shardChoice, [opt]), opt);
  assert.equal(findMatchingChoice(opt, [shardChoice]), shardChoice);
});

test('models-simpler (item 1): shows ONE server-suggested version + counted "18 other sizes" fold; handles no suggested version & only one version', async () => {
  const quants19 = Array.from({ length: 19 }, (_, i) => {
    const q = i === 4 ? 'Q4_K_M' : `Q${i + 1}`;
    return { quant: q, path: `Synth-19-${q}.gguf`, bytes: (i + 2) * 1e9 };
  });
  const searchPayload = {
    budgetGb: 28.8,
    counts: { found: 3, shown: 3, hiddenUntrusted: 0, hiddenUnsuitable: 0 },
    trusted: ['synth-org'],
    results: [
      {
        id: 'synth-org/Many-19-GGUF', owner: 'synth-org', downloads: 900, trusted: true,
        options: quants19.map((q) => ({ path: q.path, bytes: q.bytes, shards: 1, gb: q.bytes / 1e9, quant: q.quant, fits: false, fitVerdict: q.quant === 'Q4_K_M' ? 'beside' : 'instead', reasons: [] })),
        best: { path: 'Synth-19-Q4_K_M.gguf', bytes: 6e9, shards: 1, gb: 6, quant: 'Q4_K_M', fits: false, fitVerdict: 'beside', reasons: [] },
        smallestFitVerdict: 'beside',
        downloaded: [],
      },
      // Planted fault: no suggested version (`best: null`) -> show all as today and claim nothing.
      {
        id: 'synth-org/NoBest-4-GGUF', owner: 'synth-org', downloads: 300, trusted: true,
        options: [
          { path: 'NoBest-Q2_K.gguf', bytes: 3e9, shards: 1, gb: 3, quant: 'Q2_K', fits: false, fitVerdict: 'instead', reasons: [] },
          { path: 'NoBest-Q4_K_M.gguf', bytes: 5e9, shards: 1, gb: 5, quant: 'Q4_K_M', fits: false, fitVerdict: 'instead', reasons: [] },
          { path: 'NoBest-Q8_0.gguf', bytes: 9e9, shards: 1, gb: 9, quant: 'Q8_0', fits: false, fitVerdict: 'instead', reasons: [] },
          { path: 'NoBest-F16.gguf', bytes: 18e9, shards: 1, gb: 18, quant: 'F16', fits: false, fitVerdict: 'does_not_fit', reasons: [] },
        ],
        best: null,
        smallestFitVerdict: 'instead',
        downloaded: [],
      },
      // Planted fault: only one version -> show it, NO "other sizes" button.
      {
        id: 'synth-org/Solo-1-GGUF', owner: 'synth-org', downloads: 200, trusted: true,
        options: [{ path: 'Solo-Q4_K_M.gguf', bytes: 0.4e9, shards: 1, gb: 0.4, quant: 'Q4_K_M', fits: true, fitVerdict: 'beside', reasons: [] }],
        best: { path: 'Solo-Q4_K_M.gguf', bytes: 0.4e9, shards: 1, gb: 0.4, quant: 'Q4_K_M', fits: true, fitVerdict: 'beside', reasons: [] },
        smallestFitVerdict: 'beside',
        downloaded: [],
      },
    ],
  };
  const repoGroups = {
    'synth-org/Many-19-GGUF': quants19.map((q) => group(q.quant, q.path, q.bytes)),
    'synth-org/NoBest-4-GGUF': [
      group('Q2_K', 'NoBest-Q2_K.gguf', 3e9),
      group('Q4_K_M', 'NoBest-Q4_K_M.gguf', 5e9),
      group('Q8_0', 'NoBest-Q8_0.gguf', 9e9),
      group('F16', 'NoBest-F16.gguf', 18e9),
    ],
    'synth-org/Solo-1-GGUF': [group('Q4_K_M', 'Solo-Q4_K_M.gguf', 0.4e9)],
  };

  await withDom(server, {
    role: 'admin',
    hash: '#/engine/get',
    handler: makeFixture({
      searchHandler: () => searchPayload,
      repoHandler: (repo) => ({ repo, gated: '', groups: repoGroups[repo] ?? [] }),
    }),
  }, async (d) => {
    await mountSearch(d);
    await submitSearch(d, 'synth');
    await d.waitFor(() => d.q('[data-hub-result="synth-org/Many-19-GGUF"]'), { what: 'search results' });

    // 1. 19 versions with server-suggested Q4_K_M: shows ONLY 1 row + "18 other sizes" button.
    const many = d.q('[data-hub-result="synth-org/Many-19-GGUF"]');
    await d.click(many.querySelector('[data-result-button]'));
    await d.waitFor(() => many.querySelector('[data-quant-row="Q4_K_M"]'), { what: 'suggested row opened' });
    assert.equal(many.querySelectorAll('[data-quant-row]').length, 1, 'only the one suggested version shown initially');
    assert.ok(many.querySelector('[data-quant-row="Q4_K_M"] [data-suggested]'), 'server-suggested version carries Suggested badge');
    const foldBtn = many.querySelector('[data-other-sizes="18"]');
    assert.ok(foldBtn, 'fold button present with exact count');
    assert.equal(textOf(foldBtn), '18 other sizes');
    assert.equal(foldBtn.getAttribute('aria-expanded'), 'false');

    // Expanding unfolds all 19 versions and lets the person select and download any other size.
    await d.click(foldBtn);
    assert.equal(many.querySelectorAll('[data-quant-row]').length, 19, 'all 19 versions shown after clicking other sizes');
    assert.equal(foldBtn.getAttribute('aria-expanded'), 'true');
    assert.equal(textOf(foldBtn), 'Hide other sizes');
    const otherRow = many.querySelector('[data-quant-row="Q10"]');
    await d.click(otherRow.querySelector('input[type="radio"]'));
    assert.equal(otherRow.getAttribute('data-selected'), 'true', 'other size selectable');
    await d.click(otherRow.querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-download]'), { what: 'approve dialog for other size' });
    await d.click(d.byText('[data-approve-download] button', 'Cancel'));
    await d.settle(60);

    // Folding back collapses to the 1 suggested version and resets selection to it.
    await d.click(foldBtn);
    assert.equal(many.querySelectorAll('[data-quant-row]').length, 1);
    assert.equal(many.querySelector('[data-quant-row="Q4_K_M"]').getAttribute('data-selected'), 'true');

    // 2. Planted fault: no suggested version -> shows all 4 as today, NO Suggested badge, NO fold button.
    const noBest = d.q('[data-hub-result="synth-org/NoBest-4-GGUF"]');
    await d.click(noBest.querySelector('[data-result-button]'));
    await d.waitFor(() => noBest.querySelectorAll('[data-quant-row]').length === 4, { what: 'all 4 rows shown' });
    assert.equal(noBest.querySelector('[data-suggested]'), null, 'must claim nothing when server marks no suggested version');
    assert.equal(noBest.querySelector('[data-other-sizes]'), null, 'no fold button when server marks no suggested version');

    // 3. Planted fault: only one version -> shows 1 row, NO fold button.
    const solo = d.q('[data-hub-result="synth-org/Solo-1-GGUF"]');
    await d.click(solo.querySelector('[data-result-button]'));
    await d.waitFor(() => solo.querySelector('[data-quant-row="Q4_K_M"]'), { what: 'solo row shown' });
    assert.equal(solo.querySelectorAll('[data-quant-row]').length, 1);
    assert.equal(solo.querySelector('[data-other-sizes]'), null, 'no fold button when there is only one version');
  });
});

test('without the used memory of the cards nobody knows whether a model fits beside the loaded one: "instead" is not said then, "too big" still is', async () => {
  const o = (n, bytes, fitVerdict) => ({ path: `${n}.gguf`, bytes, shards: 1, gb: bytes / 1e9, quant: n, fits: true, fitVerdict, reasons: [] });
  const answer = (besideGb) => ({ budgetGb: 31.1, fitBudgets: { besideGb, insteadGb: 29, totalVramGb: 32, usedVramGb: besideGb === null ? null : 20, freeVramGb: null, cardFloorGb: 1.5, readAt: '2026-12-28T17:40:37Z' }, counts: { found: 2, shown: 2, hiddenUntrusted: 0, hiddenUnsuitable: 0 }, trusted: ['synth-org'], results: [
    { id: 'synth-org/Tiny-GGUF', owner: 'synth-org', downloads: 9, trusted: true, options: [o('Q8_0', 0.64e9, 'instead')], best: o('Q8_0', 0.64e9, 'instead'), smallestFitVerdict: 'instead', downloaded: [] },
    { id: 'synth-org/Huge-GGUF', owner: 'synth-org', downloads: 8, trusted: true, options: [o('Q8_0', 90e9, 'does_not_fit')], best: o('Q8_0', 90e9, 'does_not_fit'), smallestFitVerdict: 'does_not_fit', downloaded: [] }] });
  for (const [besideGb, tiny] of [[null, 'Not checked yet'], [0.1, 'Fits only instead of the loaded model']]) await withDom(server, { role: 'admin', hash: '#/engine/get', handler: makeFixture({ searchHandler: () => answer(besideGb), repoHandler: (repo) => ({ repo, gated: '', groups: [group('Q8_0', 'Q8_0.gguf', 0.64e9)] }) }) }, async (d) => {
    await mountSearch(d); await submitSearch(d, 'tiny'); await d.waitFor(() => d.q('[data-hub-result="synth-org/Huge-GGUF"]'), { what: 'both rows' });
    const chip = (id) => d.qa(`[data-hub-result="synth-org/${id}"] [data-fit-chip]`).map(textOf);
    assert.deepEqual([chip('Tiny-GGUF'), chip('Huge-GGUF')], [[tiny], ['Too big for your cards']]);
    await d.click(d.q('[data-hub-result="synth-org/Tiny-GGUF"] [data-result-button]')); await d.waitFor(() => d.q('[data-hub-result="synth-org/Tiny-GGUF"] [data-quant-row]'), { what: 'its version' });
    assert.deepEqual(d.qa('[data-hub-result="synth-org/Tiny-GGUF"] [data-quant-row] [data-fit-chip]').map(textOf), [tiny]);
  });
});

test('models-simpler (review): a version the server did not judge is "not checked yet", and a model with a version that fits is never "too big" as a whole', async () => {
  const o = (n, bytes, fitVerdict) => ({ path: `Many-Q${n}.gguf`, bytes, shards: 1, gb: bytes / 1e9, quant: `Q${n}`, fits: false, fitVerdict, reasons: [] });
  const judged = Array.from({ length: 12 }, (_, i) => o(i + 1, (20 - i) * 1e9, 'instead'));
  await withDom(server, {
    role: 'admin', hash: '#/engine/get',
    handler: makeFixture({
      searchHandler: () => ({ budgetGb: 28.8, counts: { found: 2, shown: 2, hiddenUntrusted: 0, hiddenUnsuitable: 0 }, trusted: ['synth-org'], results: [
        { id: 'synth-org/Many-GGUF', owner: 'synth-org', downloads: 9, trusted: true, options: judged, best: judged[0], smallestFitVerdict: 'instead', downloaded: [] },
        { id: 'synth-org/Mixed-GGUF', owner: 'synth-org', downloads: 8, trusted: true, options: [o(1, 60e9, 'does_not_fit'), o(2, 1e9, 'beside')], best: o(1, 60e9, 'does_not_fit'), smallestFitVerdict: 'beside', downloaded: [] },
      ] }),
      repoHandler: (repo) => ({ repo, gated: '', groups: Array.from({ length: 14 }, (_, i) => group(`Q${i + 1}`, `Many-Q${i + 1}.gguf`, (20 - i) * 1e9)) }),
    }),
  }, async (d) => {
    await mountSearch(d); await submitSearch(d, 'many');
    await d.waitFor(() => d.q('[data-hub-result="synth-org/Mixed-GGUF"]'), { what: 'both rows' });
    assert.deepEqual(d.qa('[data-hub-result="synth-org/Mixed-GGUF"] [data-fit-chip]').map(textOf), [], 'its smallest one fits');
    await d.click(d.q('[data-hub-result="synth-org/Many-GGUF"] [data-result-button]'));
    const more = await d.waitFor(() => d.qa('[data-hub-result="synth-org/Many-GGUF"] button').find((b) => /13 other sizes/.test(textOf(b))), { what: 'the fold' });
    await d.click(more);
    const chip = (q) => textOf(d.q(`[data-hub-result="synth-org/Many-GGUF"] [data-quant-row="${q}"] [data-fit-chip]`));
    await d.waitFor(() => d.q('[data-hub-result="synth-org/Many-GGUF"] [data-quant-row="Q14"]'), { what: 'all versions' });
    assert.equal(chip('Q12'), 'Fits only instead of the loaded model');
    for (const q of ['Q13', 'Q14']) assert.equal(chip(q), 'Not checked yet', q);
    assert.doesNotMatch(textOf(d.q('[data-hub-result="synth-org/Many-GGUF"]')), /Fits GPU/, 'no estimate of our own beside the server\'s word');
  });
});

test('models-simpler (item 2): PR #4925 fitVerdict shows all 4 verdicts; older server & unknown verdict show nothing; old fits boolean ignored', async () => {
  const searchPayload = {
    budgetGb: 28.8,
    fitBudgets: { besideGb: 0.5, insteadGb: 28.8, totalVramGb: 31.8, usedVramGb: 28.3, freeVramGb: 3.5, cardFloorGb: 1.5, readAt: '2026-12-27T21:35:00Z' },
    counts: { found: 6, shown: 6, hiddenUntrusted: 0, hiddenUnsuitable: 0 },
    trusted: ['synth-org'],
    results: [
      {
        id: 'synth-org/Verdict-Beside', owner: 'synth-org', downloads: 500, trusted: true,
        options: [{ path: 'Beside-Q4.gguf', bytes: 0.4e9, shards: 1, gb: 0.4, quant: 'Q4', fits: false, fitVerdict: 'beside', reasons: [] }],
        best: { path: 'Beside-Q4.gguf', bytes: 0.4e9, shards: 1, gb: 0.4, quant: 'Q4', fits: false, fitVerdict: 'beside', reasons: [] },
        smallestFitVerdict: 'beside', downloaded: [],
      },
      {
        id: 'synth-org/Verdict-Instead', owner: 'synth-org', downloads: 400, trusted: true,
        options: [{ path: 'Instead-Q4.gguf', bytes: 16e9, shards: 1, gb: 16, quant: 'Q4', fits: true, fitVerdict: 'instead', reasons: [] }],
        best: { path: 'Instead-Q4.gguf', bytes: 16e9, shards: 1, gb: 16, quant: 'Q4', fits: true, fitVerdict: 'instead', reasons: [] },
        smallestFitVerdict: 'instead', downloaded: [],
      },
      {
        id: 'synth-org/Verdict-TooBig', owner: 'synth-org', downloads: 300, trusted: true,
        options: [{ path: 'TooBig-Q4.gguf', bytes: 70e9, shards: 1, gb: 70, quant: 'Q4', fits: true, fitVerdict: 'does_not_fit', reasons: [] }],
        best: { path: 'TooBig-Q4.gguf', bytes: 70e9, shards: 1, gb: 70, quant: 'Q4', fits: true, fitVerdict: 'does_not_fit', reasons: [] },
        smallestFitVerdict: 'does_not_fit', downloaded: [],
      },
      {
        id: 'synth-org/Verdict-Null', owner: 'synth-org', downloads: 200, trusted: true,
        options: [{ path: 'Null-Q4.gguf', bytes: 0, shards: 1, gb: 0, quant: 'Q4', fits: false, fitVerdict: null, reasons: [] }],
        best: { path: 'Null-Q4.gguf', bytes: 0, shards: 1, gb: 0, quant: 'Q4', fits: false, fitVerdict: null, reasons: [] },
        smallestFitVerdict: null, downloaded: [],
      },
      // Planted fault: verdict missing (older server without fitVerdict / smallestFitVerdict, even with fits: true).
      {
        id: 'synth-org/Verdict-Missing', owner: 'synth-org', downloads: 150, trusted: true,
        options: [{ path: 'Missing-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, reasons: [] }],
        best: { path: 'Missing-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, reasons: [] },
        downloaded: [],
      },
      // Planted fault: unknown verdict value -> must show nothing, never raw word.
      {
        id: 'synth-org/Verdict-Bogus', owner: 'synth-org', downloads: 100, trusted: true,
        options: [{ path: 'Bogus-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, fitVerdict: 'maybe_later', reasons: [] }],
        best: { path: 'Bogus-Q4.gguf', bytes: 4e9, shards: 1, gb: 4, quant: 'Q4', fits: true, fitVerdict: 'maybe_later', reasons: [] },
        smallestFitVerdict: 'turbo_fit', downloaded: [],
      },
    ],
  };

  await withDom(server, {
    role: 'admin',
    hash: '#/engine/get',
    handler: makeFixture({
      searchHandler: () => searchPayload,
      repoHandler: (repo) => ({ repo, gated: '', groups: [group('Q4', `${repo.split('/')[1].split('-')[1]}-Q4.gguf`, 4e9)] }),
    }),
  }, async (d) => {
    await mountSearch(d);
    await submitSearch(d, 'verdict');
    await d.waitFor(() => d.q('[data-hub-result="synth-org/Verdict-Bogus"]'), { what: 'all 6 verdict rows' });

    const chip = (id) => textOf(d.q(`[data-hub-result="${id}"] [data-fit-chip]`));
    assert.equal(chip('synth-org/Verdict-Beside'), 'Fits beside the loaded model');
    assert.equal(chip('synth-org/Verdict-Instead'), 'Fits only instead of the loaded model');
    assert.equal(chip('synth-org/Verdict-TooBig'), 'Too big for your cards');
    assert.equal(chip('synth-org/Verdict-Null'), 'Not checked yet');
    assert.equal(d.q('[data-hub-result="synth-org/Verdict-Missing"] [data-fit-chip]'), null, 'older server without fitVerdict shows nothing');
    assert.equal(d.q('[data-hub-result="synth-org/Verdict-Bogus"] [data-fit-chip]'), null, 'unknown verdict shows nothing');
    assert.doesNotMatch(d.text(), /maybe_later|turbo_fit/, 'raw unknown verdict never shown');

    // Expanding Bogus also shows nothing for its fit verdict (and never raw string).
    await d.click(d.q('[data-hub-result="synth-org/Verdict-Bogus"] [data-result-button]'));
    await d.waitFor(() => d.q('[data-hub-result="synth-org/Verdict-Bogus"] [data-quant-row="Q4"]'), { what: 'bogus expanded' });
    assert.equal(d.q('[data-hub-result="synth-org/Verdict-Bogus"] [data-quant-row="Q4"] [data-fit-chip]'), null);

    // Expanding TooBig shows "Too big for your cards" on both row and approve dialog.
    await d.click(d.q('[data-hub-result="synth-org/Verdict-TooBig"] [data-result-button]'));
    await d.waitFor(() => d.q('[data-hub-result="synth-org/Verdict-TooBig"] [data-quant-row="Q4"]'), { what: 'tooBig expanded' });
    assert.equal(textOf(d.q('[data-hub-result="synth-org/Verdict-TooBig"] [data-quant-row="Q4"] [data-fit-chip]')), 'Too big for your cards');
    await d.click(d.q('[data-hub-result="synth-org/Verdict-TooBig"] [data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-too-big]'), { what: 'approve dialog too-big warning' });
    assert.equal(textOf(d.q('[data-approve-download] [data-fit-chip]')), 'Too big for your cards');
  });
});
