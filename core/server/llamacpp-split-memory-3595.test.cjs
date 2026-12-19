'use strict';
// noevia#3595: memory estimates for split GGUF models must sum every part, and refuse (say they
// cannot estimate) when any part is missing or invalid. Uses sparse synthetic GGUF files only.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const davParseWasm = require('./dav-parse-wasm.cjs');
const { createModelManager } = require('./model-manager.cjs');

const skipWasm = !fs.existsSync(process.env.DAV_PARSE_WASM || davParseWasm.DEFAULT_WASM)
  && process.env.DAV_PARSE_WASM_REQUIRED !== '1'
  && 'dav-parse.wasm not built';

function gguf(kv) {
  const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
  const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
  const str = (s) => { const b = Buffer.from(s); return Buffer.concat([u64(b.length), b]); };
  const val = (type, v) => (type === 4 ? u32(v) : str(v));
  return Buffer.concat([
    Buffer.from('GGUF'), u32(3), u64(0), u64(Object.keys(kv).length),
    ...Object.entries(kv).map(([k, [t, v]]) => Buffer.concat([str(k), u32(t), val(t, v)])),
  ]);
}

function writeSparseGguf(filePath, sizeBytes) {
  const header = gguf({
    'general.architecture': [8, 'llama'],
    'llama.context_length': [4, 8192],
    'llama.embedding_length': [4, 4096],
    'llama.block_count': [4, 32],
    'llama.attention.head_count': [4, 32],
    'llama.attention.head_count_kv': [4, 8],
    'tokenizer.chat_template': [8, '{{ messages }}'],
  });
  const fd = fs.openSync(filePath, 'w');
  try {
    fs.writeSync(fd, header, 0, header.length, 0);
    fs.ftruncateSync(fd, sizeBytes);
  } finally {
    fs.closeSync(fd);
  }
}

const GIB = 1024 ** 3;

function setupSplit(t, shardSizes, budgetGib, { removeShard = null } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'split-3595-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const total = shardSizes.length;
  for (let i = 0; i < total; i += 1) {
    const part = i + 1;
    if (part === removeShard) continue;
    const name = `demo-${String(part).padStart(5, '0')}-of-${String(total).padStart(5, '0')}.gguf`;
    writeSparseGguf(path.join(dir, name), shardSizes[i]);
  }
  const firstName = `demo-00001-of-${String(total).padStart(5, '0')}.gguf`;
  const ini = path.join(dir, 'models.ini');
  fs.writeFileSync(ini, `version = 1\n\n[split]\nmodel = /models/${firstName}\nctx-size = 4096\ncache-ram = 0\n`);
  const calls = [];
  const m = createModelManager({
    kind: 'llamacpp',
    baseUrl: 'http://synthetic',
    presetPath: ini,
    autoconfig: { modelsPath: dir, cacheRamMaxMib: 1024 },
    gate: require('./fixtures/fake-inference-gate.cjs').fakeGate(),
    inferenceBudget: { budgetGib: () => budgetGib },
    fetchJson: async (url, options = {}) => {
      const p = new URL(url).pathname;
      calls.push(`${options.method || 'GET'} ${p}`);
      return { ok: true, status: 200, body: p === '/models' ? { data: [{ id: 'split', status: { value: 'unloaded' } }] } : { success: true } };
    },
  });
  return { m, calls };
}

test('split model sums every shard and refuses when combined size exceeds budget (#3595)', { skip: skipWasm }, async (t) => {
  // Shard 1 is 20 GiB, shard 2 is 15 GiB -> 35 GiB weights total.
  // A 30 GiB budget would admit shard 1 alone, so refusing proves both shards were counted.
  const { m, calls } = setupSplit(t, [20 * GIB, 15 * GIB], 30);
  const res = await m.load('split');
  assert.equal(res.ok, false);
  assert.equal(res.status, 409);
  assert.equal(res.body.code, 'inference_budget');
  assert.match(res.body.error, /weights 35\b/);
  assert.equal(calls.includes('POST /models/load'), false);

  const loadRef = await m.loadRefusal('split');
  assert.ok(loadRef && loadRef.code === 'inference_budget');
  assert.ok(loadRef.estimate.modelGib >= 35);

  const presetRef = await m.presetRefusal('split', { 'ctx-size': '4096', 'cache-ram': '0' });
  assert.ok(presetRef && presetRef.code === 'inference_budget');
  assert.ok(presetRef.estimate.modelGib >= 35);
});

test('split model with a missing shard cannot produce an estimate (#3595)', { skip: skipWasm }, async (t) => {
  // Shard 1 alone (20 GiB) would exceed a 10 GiB budget; returning null proves the missing shard
  // causes readModel to refuse rather than estimating from shard 1 alone.
  const { m } = setupSplit(t, [20 * GIB, 15 * GIB], 10, { removeShard: 2 });
  assert.equal(await m.loadRefusal('split'), null);
  assert.equal(await m.presetRefusal('split', { 'ctx-size': '4096', 'cache-ram': '0' }), null);
});
