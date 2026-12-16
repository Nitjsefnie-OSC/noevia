'use strict';
// L41 PR D6: RunDetail live progress, mid-run steering (with honest past-cutoff state),
// persisted outputs (preview/download/save-to-own-Space), redacted tool calls & Diary (hidden).
if (!globalThis.DOMRect) {
  globalThis.DOMRect = class {
    constructor(x = 0, y = 0, w = 0, h = 0) {
      this.x = x; this.y = y; this.width = w; this.height = h;
      this.top = y; this.left = x; this.right = x + w; this.bottom = y + h;
    }
  };
}
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function ensureDomShims(d) {
  if (!globalThis.window.DOMRect) globalThis.window.DOMRect = globalThis.DOMRect;
  if (!globalThis.ResizeObserver) globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  if (!globalThis.window.ResizeObserver) globalThis.window.ResizeObserver = globalThis.ResizeObserver;
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
}

async function mountRunDetail(d, props, { withAreas = true } = {}) {
  ensureDomShims(d);
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { RunDetail } = await d.ssr('/src/v2/surfaces/RunDetail.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'alice-1', username: 'alice', role: 'admin', displayName: 'Alice' }, authenticated: true };
  const inner = h(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, h(RunDetail, props));
  const wrapped = h(UnfinishedProvider, null, inner);
  const tree = withAreas ? h(AreasProvider, null, wrapped) : wrapped;
  await d.mount(h(SessionContext.Provider, { value: session }, tree));
  await d.settle(200);
}

test('pure model: redactClientToolDisplay masks secrets/keys/tokens and hides Diary touches', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents' }, async (d) => {
    const m = await d.ssr('/src/v2/lib/run-detail-model.ts');
    const sec = m.redactClientToolDisplay(
      'http.get',
      'Authorization: Bearer super_secret_tok {"url":"https://ok","api_key":"sk-proj-secret123456","token":"ghp_abc1234567890"}',
    );
    assert.equal(sec.diaryHidden, false);
    assert.doesNotMatch(sec.arg, /super_secret_tok|sk-proj-secret123456|ghp_abc1234567890/);
    assert.match(sec.arg, /\[redacted\]/);

    const pem = m.redactClientToolDisplay('ssh.read', '-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----');
    assert.equal(pem.arg, '[redacted]');

    const diaryTool = m.redactClientToolDisplay('diary.search', 'private reflection');
    assert.equal(diaryTool.diaryHidden, true);
    assert.equal(diaryTool.tool, 'Diary (hidden)');
    assert.equal(diaryTool.arg, 'Diary (hidden)');

    const diaryPath = m.redactClientToolDisplay('fs.read', '/var/lib/noevia-diary/entries/2026-12-15.md');
    assert.equal(diaryPath.diaryHidden, true);
    assert.equal(diaryPath.arg, 'Diary (hidden)');
  });
});

test('RunDetail renders live steps, redacted tools + Diary (hidden), XSS-safe output preview, download, and Save to own Space', async () => {
  const now = Date.now();
  const savedPages = [];
  const runId = 'a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4';
  const outputMarkdown = '# Storage Audit\n\nAll NVMe drives healthy.\n\n<script>window.__xss=1</script><img src=x onerror=alert(1)>';

  const handler = (rel, method, body) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces' && method === 'GET') {
      return { revision: 1, spaces: [{ id: 'sp-alice', name: 'Alice Notes', createdAt: now, updatedAt: now }] };
    }
    if (p === '/api/spaces/sp-alice/pages' && method === 'POST') {
      savedPages.push(body);
      return { page: { id: 'pg-saved-1', title: body.title, bytes: body.content.length, updatedAt: now, createdAt: now } };
    }
    if (p === `/api/agents/runs/${runId}` && method === 'GET') {
      return {
        id: runId,
        title: 'Storage Audit',
        channel: 'ops',
        kind: 'task',
        state: 'done',
        model: 'synth-model',
        archived: false,
        steerable: false,
        steers: [{ id: 'st_1', channel: 'ops', runId, instruction: 'Check NVMe temps first', createdAt: now - 5000, appliedAt: now - 4000 }],
        steps: [
          { id: 'budgets', label: 'Check budgets', state: 'done' },
          { id: 'write', label: 'Write result', state: 'done' },
        ],
        tools: [
          { at: now - 3000, tool: 'http.get', arg: 'Authorization: Bearer raw_leak_999 api_key=sk-proj-rawleak9999', ok: true },
          { at: now - 2000, tool: 'diary.read', arg: 'secret diary text', ok: true },
        ],
        outputs: [
          { id: `${runId}:report.md`, name: 'report.md', title: 'Storage Audit', mimeType: 'text/markdown', bytes: outputMarkdown.length, excerpt: 'All NVMe drives healthy.', createdAt: now - 1000 },
        ],
        attachments: [{ name: 'smartctl.txt', bytes: 512 }],
        task: { prompt: 'Audit storage', channel: 'ops', channelContext: { channelId: 'ch_ops', projectId: 'p', memoryNamespace: 'chan:alice:ch_ops', workerLane: 'lane_ops' } },
      };
    }
    if (p === `/api/agents/runs/${runId}/outputs/report.md` && method === 'GET') {
      return new Response(outputMarkdown, {
        status: 200,
        headers: {
          'content-type': 'text/markdown; charset=utf-8',
          'content-disposition': 'attachment; filename="report.md"',
          'x-content-type-options': 'nosniff',
        },
      });
    }
    if (p === '/api/agents/audit') return { entries: [] };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: `#/agents/tasks/${runId}`, handler }, async (d) => {
    await mountRunDetail(d, {
      id: runId,
      runs: [{ id: runId, title: 'Storage Audit', channel: 'ops', state: 'done', elapsed: '5 s', archived: false }],
      feedItems: [],
      loading: false,
      refresh: async () => {},
      onOpen: () => {},
    });

    await d.waitFor(() => d.q('[data-run-detail-steps]'), { what: 'live steps section' });
    await d.waitFor(() => d.q('[data-run-detail-outputs]'), { what: 'persisted outputs section' });
    await d.waitFor(() => d.q('[data-run-detail-tools]'), { what: 'redacted tools section' });

    // Redaction & Diary (hidden) assertions
    const toolsText = d.q('[data-run-detail-tools]').textContent;
    assert.doesNotMatch(toolsText, /raw_leak_999|sk-proj-rawleak9999|secret diary text/, 'raw secrets and diary content must never render');
    assert.match(toolsText, /\[redacted\]/, 'secrets masked as [redacted]');
    assert.ok(d.q('[data-run-tool-diary-hidden]'), 'Diary touch renders Diary (hidden) placeholder');
    assert.match(d.q('[data-run-tool-diary-hidden]').textContent, /Diary \(hidden\)/);

    // Download anchor uses attachment URL
    const dl = d.q('[data-run-output-download="report.md"]');
    assert.equal(dl.getAttribute('download'), 'report.md');
    assert.equal(dl.getAttribute('href'), `/api/agents/runs/${runId}/outputs/report.md`);

    // Preview renders XSS-safe Markdown
    await d.click(d.q('[data-run-output-preview-btn="report.md"]'));
    const preview = await d.waitFor(() => d.q('[data-run-output-preview="report.md"]'), { what: 'output preview' });
    assert.match(preview.textContent, /All NVMe drives healthy\./);
    assert.equal(d.w.document.querySelectorAll('script').length, 0, 'no <script> elements injected from output');
    assert.equal(preview.querySelectorAll('[onerror]').length, 0, 'no onerror attributes injected from output');

    // Save to Space posts strictly to user's own Space
    await d.click(d.q('[data-run-output-save="report.md"]'));
    await d.waitFor(() => savedPages.length === 1, { what: 'POST /api/spaces/sp-alice/pages' });
    assert.equal(savedPages[0].title, 'Storage Audit');
    assert.match(savedPages[0].content, /All NVMe drives healthy/);
    await d.waitFor(() => d.q('[data-run-output-open-space="report.md"]'), { what: 'Open in Space link after save' });
  });
});

test('RunDetail mid-run steering queues when steerable and honestly switches to past-cutoff notice when refused', async () => {
  const now = Date.now();
  const runId = 'b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5';
  let steerCalls = 0;
  const queuedSteers = [];

  const handler = (rel, method, body) => {
    const p = new URL(rel, 'http://localhost').pathname;
    if (p === '/api/features') return { flags: { agents: true }, features: [] };
    if (p === '/api/specialists') return { revision: 1, specialists: [] };
    if (p === '/api/spaces') return { revision: 1, spaces: [] };
    if (p === `/api/agents/runs/${runId}` && method === 'GET') {
      return {
        id: runId,
        title: 'Live Pool Check',
        channel: 'ops',
        kind: 'task',
        state: 'running',
        model: 'synth-model',
        archived: false,
        steerable: steerCalls < 2,
        steers: [...queuedSteers],
        steps: [{ id: 'write', label: 'Write result', state: 'running' }],
        tools: [],
        outputs: [],
        attachments: [],
      };
    }
    if (p === `/api/agents/runs/${runId}/steer` && method === 'POST') {
      steerCalls += 1;
      if (steerCalls === 1) {
        const steer = { id: 'st_live_1', channel: 'ops', runId, instruction: body.text, createdAt: now, appliedAt: null };
        queuedSteers.push(steer);
        return { steerable: true, steer };
      }
      return { steerable: false, reason: 'past_steerable_point' };
    }
    if (p === '/api/agents/audit') return { entries: [] };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: `#/agents/tasks/${runId}`, handler }, async (d) => {
    await mountRunDetail(d, {
      id: runId,
      runs: [{ id: runId, title: 'Live Pool Check', channel: 'ops', state: 'running', elapsed: '2 s', archived: false }],
      feedItems: [],
      loading: false,
      refresh: async () => {},
      onOpen: () => {},
    });

    await d.waitFor(() => d.q('[data-run-steer-input]'), { what: 'steer input on active steerable run' });
    // 1. First steer succeeds and appears in steer list
    await d.setValue(d.q('[data-run-steer-input]'), 'Prioritize NVMe 1');
    await d.click(d.q('[data-run-steer-send]'));
    await d.waitFor(() => d.q('[data-run-steer-item="st_live_1"]'), { what: 'queued steer item' });
    assert.match(d.q('[data-run-steer-feedback="ok"]').textContent, /Queued/);

    // 2. Second steer hits past_steerable_point -> form closes honestly with warning (never fake queued!)
    await d.setValue(d.q('[data-run-steer-input]'), 'Too late instruction');
    await d.click(d.q('[data-run-steer-send]'));
    await d.waitFor(() => d.q('[data-run-steer-closed]'), { what: 'honest past-cutoff notice' });
    assert.equal(d.q('[data-run-steer-form]'), null, 'steer form hides once past cutoff');
    assert.equal(d.qa('[data-run-steer-item]').length, 1, 'refused steer must not be added as queued');
  });
});
