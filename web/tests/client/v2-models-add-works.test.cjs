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
    if (p === '/api/model-manager/sections' && method === 'GET') return { revision: 'r0', unregistered };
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
    assert.equal(row.querySelector('[data-result-fit]').getAttribute('data-result-fit'), 'unknown');
    assert.equal(textOf(row.querySelector('[data-fit-chip]')), 'Not checked yet');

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
  const setups = [];
  let modelEvents = 0;

  await withDom(server, {
    role: 'admin',
    hash: '#/chat',
    handler: (rel, method, body) => makeFixture({
      jobs,
      jobsError,
      queue: [], // Real server has /api/models/autotune/queue (array, NOT 404 null!).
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

    // Connection returns and download finishes; presets/reload returns 409 (a model is loaded).
    jobsError = false;
    jobs = [{ id: 'j1', repo: 'community-lab/Whisper-Tiny-GGUF', filename: 'Whisper-Tiny-Q4_K_M.gguf', status: 'done', pct: 100, bytes: 0.45e9, downloaded: 0.45e9, error: null }];
    await d.act(async () => { notifyDownloadsChanged(); });
    await d.waitFor(() => setups.includes('Whisper-Tiny-Q4_K_M') && d.q('[data-tray-setup]'), { what: 'safe-defaults ran and surfaced 409 afterUnload notice' });
    assert.match(textOf(d.q('[data-tray-setup]')), /shows in the list after the loaded models are unloaded/);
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
