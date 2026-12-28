'use strict';
// A97b: Deterministic synthetic before/after evaluation + planted-fault tests + Rust/Node parity
// check for hybrid lexical + dense vector project search (RAG_HYBRID_LEXICAL, strictly OFF by default).
// Synthetic QA data only.
process.env.NODE_ENV = 'test';
const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

for (const k of Object.keys(process.env)) {
  if (/^(RERANK_|RAG_|NOEVIA_FEATURE_RAG|EMBEDDING_|EMBED_|NOEVIA_SEARCH_VERSIONS)/.test(k)) delete process.env[k];
}

const hybrid = require('./rag-hybrid.cjs');
const slots = require('./vector-slots.cjs');

let depsOk = true;
try { require('better-sqlite3'); require('sqlite-vec'); } catch { depsOk = false; }
const dbTest = depsOk ? test : test.skip;

const FIXTURE_PATH = path.resolve(__dirname, '../../rs/crates/project-retrieval/tests/fixtures/hybrid-lexical-eval.v1.json');
const FIXTURE = JSON.parse(fs.readFileSync(FIXTURE_PATH, 'utf8'));

const USER = 'qa-user-a97b';
const PROJECT = 'qa-proj-a97b';

function sha256(text) {
  return crypto.createHash('sha256').update(String(text)).digest('hex');
}

function populateDb(dbPath, fixtureData) {
  const Database = require('better-sqlite3');
  const sqliteVec = require('sqlite-vec');
  fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  const db = new Database(dbPath);
  db.pragma('journal_mode = WAL');
  sqliteVec.load(db);
  db.exec(`
    CREATE TABLE chunks (
      id INTEGER PRIMARY KEY,
      file TEXT NOT NULL,
      chunk_no INTEGER NOT NULL,
      body TEXT NOT NULL,
      content_hash TEXT NOT NULL,
      updated_at TEXT NOT NULL DEFAULT (datetime('now')),
      version TEXT,
      direct INTEGER,
      kind TEXT,
      meta TEXT
    );
    CREATE UNIQUE INDEX idx_chunks_file_hash ON chunks(file, content_hash);
    CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
  `);
  const slot = slots.ensureSlot(db, fixtureData.target, fixtureData.dim);
  const ins = db.prepare(
    "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (?, ?, 0, ?, ?, ?, 0, 'text', NULL)",
  );
  const rows = [];
  for (const c of fixtureData.chunks) {
    const h = sha256(c.body);
    ins.run(c.id, c.file, c.body, h, `v1-${c.file}`);
    rows.push({ id: c.id, hash: h, vector: c.embedding });
  }
  slots.writeVectors(db, slot, rows);
  db.close();
  return slot;
}

function freshRag(dir, queryVecMap, { rerankHandler = null, active = () => true } = {}) {
  delete require.cache[require.resolve('./rag.cjs')];
  const rag = require('./rag.cjs');
  rag._test.setRagFetch(async (url, init) => {
    const body = JSON.parse(init.body);
    if (String(url).includes('/rerank')) {
      if (!rerankHandler) return new Response('not configured', { status: 500 });
      return rerankHandler(body);
    }
    const data = body.input.map((t, index) => {
      // Strip embeddinggemma-2 query framing prefix if present.
      const raw = String(t).replace(/^task: search result \| query: /, '');
      const vec = queryVecMap.get(raw) || new Array(FIXTURE.dim).fill(0);
      return { index, embedding: vec };
    });
    return new Response(JSON.stringify({ data }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  });
  rag.init({
    dataDir: dir,
    inferenceUrl: 'http://127.0.0.1:9/v1',
    userDataDirFn: (u) => path.join(dir, 'users', u),
    userActive: (u) => active() && u === USER,
    embeddingConfig: { active: () => ({ ...FIXTURE.target, baseUrl: 'http://127.0.0.1:9' }) },
  });
  return rag;
}

async function withHybrid(rag, val, fn) {
  rag._test.latchHybridSwitch(val === undefined ? {} : { RAG_HYBRID_LEXICAL: val });
  try { return await fn(); } finally { rag._test.latchHybridSwitch({}); }
}

test('A97b flag parser is strictly OFF by default', () => {
  for (const on of ['1', 'true', 'TRUE', 'True', 'yes', 'YES', 'on', 'ON', ' 1 ', '\tYes\n']) {
    assert.equal(hybrid.isHybridEnabled(on), true, `expected ON for ${JSON.stringify(on)}`);
  }
  for (const off of [undefined, null, '', '   ', '0', 'false', 'no', 'off', '2', 'enabled', '10']) {
    assert.equal(hybrid.isHybridEnabled(off), false, `expected OFF for ${JSON.stringify(off)}`);
  }
});

dbTest('A97b synthetic before/after eval: exact-word rescue + zero semantic regression', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-eval-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', `${PROJECT}.db`);
  populateDb(dbPath, FIXTURE);
  const qMap = new Map(FIXTURE.queries.map((q) => [q.query, q.embedding]));
  const rag = freshRag(dir, qMap);

  let exactTotal = 0; let exactOff = 0; let exactOn = 0; let exactOffRr = 0; let exactOnRr = 0;
  let semTotal = 0; let semOff = 0; let semOn = 0; let semOffRr = 0; let semOnRr = 0;
  const lines = [];

  for (const q of FIXTURE.queries) {
    const offHits = await withHybrid(rag, undefined, () => rag.searchProject(PROJECT, q.query, USER));
    const onHits = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, q.query, USER));

    const rOff = offHits.findIndex((h) => h.file === q.gold_file) + 1;
    const rOn = onHits.findIndex((h) => h.file === q.gold_file) + 1;

    assert.equal(rOff > 0, q.expect_off_hit, `${q.id}: OFF rank=${rOff}`);
    assert.ok(rOn > 0 && rOn <= q.expect_on_max_rank, `${q.id}: expected ON rank <= ${q.expect_on_max_rank}, got ${rOn}`);
    for (const h of onHits) {
      assert.ok(Number.isFinite(h.score) && h.score > 0 && h.score <= 1, `${q.id}: score ${h.score}`);
    }
    lines.push(`${q.id} (${q.kind}): OFF=${rOff || 'None'} -> ON=${rOn} top=${JSON.stringify(onHits.slice(0, 3).map((h) => [h.file, h.score]))}`);

    if (q.kind === 'exact') {
      exactTotal += 1;
      if (rOff > 0) exactOff += 1;
      exactOn += 1;
      exactOffRr += rOff > 0 ? 1 / rOff : 0;
      exactOnRr += 1 / rOn;
    } else {
      semTotal += 1;
      if (rOff > 0) semOff += 1;
      semOn += 1;
      semOffRr += rOff > 0 ? 1 / rOff : 0;
      semOnRr += 1 / rOn;
    }
  }
  console.log(`A97b Node Eval Summary:\n${lines.join('\n')}\nExact (${exactTotal}): Recall@6 OFF=${exactOff}/${exactTotal} -> ON=${exactOn}/${exactTotal}, MRR OFF=${(exactOffRr / exactTotal).toFixed(3)} -> ON=${(exactOnRr / exactTotal).toFixed(3)}\nSemantic (${semTotal}): Recall@6 OFF=${semOff}/${semTotal} -> ON=${semOn}/${semTotal}, MRR OFF=${(semOffRr / semTotal).toFixed(3)} -> ON=${(semOnRr / semTotal).toFixed(3)}`);

  assert.equal(exactOff, 0);
  assert.equal(exactOn, exactTotal);
  assert.equal(semOff, semTotal);
  assert.equal(semOn, semTotal);
  const offMrr = (exactOffRr + semOffRr) / (exactTotal + semTotal);
  const onMrr = (exactOnRr + semOnRr) / (exactTotal + semTotal);
  assert.ok(onMrr >= offMrr + 0.5 - 1e-9, `expected onMrr (${onMrr}) >= offMrr (${offMrr}) + 0.5`);

  // Rust <-> Node exact top-hit parity check across all 10 queries in hybrid-lexical-eval.v1.json:
  const rustParityExpected = [
    ['q_err_code', [['runbook-transport.md', 0.556], ['infra-overview.md', 0.444], ['infra-metrics.md', 0.437]]],
    ['q_sku', [['parts-catalog-a.md', 0.991], ['parts-catalog-b.md', 0.556]]],
    ['q_config_flag', [['runtime-flags.md', 0.954], ['ml-serving-f.md', 0.761], ['ml-serving-a.md', 0.444]]],
    ['q_version', [['changelog-prev.md', 0.991], ['changelog-v241.md', 0.556]]],
    ['q_noncontig_terms', [['infra-overview.md', 0.444], ['consensus-notes.md', 0.444], ['infra-metrics.md', 0.437]]],
    ['q_exact_phrase', [['security-notes.md', 0.848], ['tls-audit.md', 0.556], ['infra-overview.md', 0.444]]],
    ['q_filename', [['finance/INV_8831_LEDGER.md', 0.556], ['parts-catalog-a.md', 0.444]]],
    ['q_sem_outage', [['dr-playbook.md', 0.444]]],
    ['q_sem_thermal', [['chassis-airflow.md', 0.444], ['ml-serving-b.md', 0.356]]],
    ['q_sem_rotation', [['trust-lifecycle.md', 0.444]]],
  ];
  for (const [qid, wantTop] of rustParityExpected) {
    const q = FIXTURE.queries.find((x) => x.id === qid);
    const got = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, q.query, USER));
    assert.deepEqual(
      got.slice(0, wantTop.length).map((h) => [h.file, h.score]),
      wantTop,
      `Rust/Node parity mismatch on ${qid}`,
    );
    if (qid === 'q_sem_outage') {
      assert.equal(got.length, 1, 'q_sem_outage must have zero lexical distractors after stopword expansion');
    }
  }
});

dbTest('Planted Fault 1: flag OFF exact parity (zero lexical rescue, identical scores)', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-f1-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', `${PROJECT}.db`);
  populateDb(dbPath, FIXTURE);
  const qMap = new Map(FIXTURE.queries.map((q) => [q.query, q.embedding]));
  const rag = freshRag(dir, qMap);

  const q = FIXTURE.queries[0]; // ERR_EPIPE_7741
  const baseline = await withHybrid(rag, undefined, () => rag.searchProject(PROJECT, q.query, USER));
  for (const val of ['', '0', 'false', 'no', 'off', '2']) {
    const got = await withHybrid(rag, val, () => rag.searchProject(PROJECT, q.query, USER));
    assert.deepEqual(got, baseline, `flag ${JSON.stringify(val)} must match baseline`);
  }
  assert.ok(baseline.every((h) => h.file !== q.gold_file), 'OFF must never rescue lexical hit');
});

dbTest('Planted Fault 2: stale version, pending delete, image, direct, unmapped chunks never leak', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-f2-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', `${PROJECT}.db`);
  const slot = populateDb(dbPath, FIXTURE);

  // Plant forbidden rows carrying exclusive marker LEAK_GUARD_9991.
  const Database = require('better-sqlite3');
  const sqliteVec = require('sqlite-vec');
  const db = new Database(dbPath);
  sqliteVec.load(db);
  const zeroVec = slots.serializeF32([0, 0, 0, 0, 0, 0, 0, 1]);
  db.prepare("INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (101, 'img-leak.png', 0, 'LEAK_GUARD_9991 caption', 'img:aaaa', NULL, 0, 'image', '{}')").run();
  db.prepare(`INSERT INTO ${slot.table} (chunk_id, embedding) VALUES (101, ?)`).run(zeroVec);
  db.prepare(`INSERT INTO ${slot.map} (chunk_id, content_hash) VALUES (101, 'img:aaaa')`).run();
  db.prepare("INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (102, 'small-direct.md', 0, 'LEAK_GUARD_9991 small file', 'h102', 'v1', 1, 'text', NULL)").run();
  db.prepare(`INSERT INTO ${slot.map} (chunk_id, content_hash) VALUES (102, 'h102')`).run();
  db.prepare("INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (103, 'unmapped.md', 0, 'LEAK_GUARD_9991 unmapped row', 'h103', 'v1', 0, 'text', NULL)").run();
  db.prepare(`INSERT INTO ${slot.map} (chunk_id, content_hash) VALUES (103, 'wrong-hash')`).run();
  db.close();

  let active = true;
  const qMap = new Map([
    ['LEAK_GUARD_9991', [0, 0, 0, 0, 0, 0, 0, 0]],
    ['ERR_EPIPE_7741', [0.98, 0.2, 0, 0, 0, 0, 0, 0]],
    ['SKU-9942-B', [0, 1, 0, 0, 0, 0, 0, 0]],
  ]);
  const rag = freshRag(dir, qMap, { active: () => active });
  const warn = console.warn;
  console.warn = () => {};
  try {
    const leak = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, 'LEAK_GUARD_9991', USER));
    assert.deepEqual(leak, [], 'image, direct, and unmapped rows must never leak');

    // Simulate pending delete on runbook-transport.md (inactive user leaves rows in DB + null wanted version).
    active = false;
    rag.deleteProjectFile(PROJECT, 'runbook-transport.md', USER);
    active = true;
    const afterDel = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, 'ERR_EPIPE_7741', USER));
    assert.ok(afterDel.every((h) => h.file !== 'runbook-transport.md'), 'pending-delete file must never leak');
  } finally {
    console.warn = warn;
  }
});

dbTest('Planted Fault 3: degenerate, punctuation-only, whitespace, and huge queries stay safe', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-f3-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', `${PROJECT}.db`);
  populateDb(dbPath, FIXTURE);
  const rag = freshRag(dir, new Map());

  const hugePunct = '?!@# --- ___ ... '.repeat(10000);
  for (const q of ['', '   \t\r\n  ', '!!!???...---___', 'the and is of in on', hugePunct]) {
    const hits = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, q, USER));
    assert.deepEqual(hits, [], `expected empty for degenerate query len=${q.length}`);
  }
  const hugeValid = `ERR_EPIPE_7741 ${'x'.repeat(50000)}`;
  const rescued = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, hugeValid, USER));
  assert.equal(rescued[0]?.file, 'runbook-transport.md');
  assert.ok(Number.isFinite(rescued[0]?.score) && rescued[0].score > 0 && rescued[0].score <= 1);
});

dbTest('Planted Fault 4: cross-project isolation', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-f4-'));
  const fa = {
    ...FIXTURE,
    chunks: [{ id: 1, file: 'alpha.md', body: 'Project Alpha secret marker ALPHA_X4410', embedding: [0, 0, 0, 0, 0, 0, 0, 1] }],
  };
  const fb = {
    ...FIXTURE,
    chunks: [{ id: 1, file: 'beta.md', body: 'Project Beta secret marker BETA_Y8820', embedding: [0, 0, 0, 0, 0, 0, 0, 1] }],
  };
  populateDb(path.join(dir, 'users', USER, 'rag', 'proj-alpha.db'), fa);
  populateDb(path.join(dir, 'users', USER, 'rag', 'proj-beta.db'), fb);
  const rag = freshRag(dir, new Map());

  assert.deepEqual(await withHybrid(rag, '1', () => rag.searchProject('proj-alpha', 'BETA_Y8820', USER)), []);
  assert.deepEqual(await withHybrid(rag, '1', () => rag.searchProject('proj-beta', 'ALPHA_X4410', USER)), []);
  const ok = await withHybrid(rag, '1', () => rag.searchProject('proj-alpha', 'ALPHA_X4410', USER));
  assert.equal(ok.length, 1);
  assert.equal(ok[0].file, 'alpha.md');
});

dbTest('Planted Fault 5: exact-word rescue feeds reranker pool and degrades cleanly on reranker failure', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-f5-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', `${PROJECT}.db`);
  populateDb(dbPath, FIXTURE);
  const q = FIXTURE.queries[0]; // ERR_EPIPE_7741
  const qMap = new Map([[q.query, q.embedding]]);

  let seenTexts = [];
  let failRerank = false;
  const rag = freshRag(dir, qMap, {
    rerankHandler: async (body) => {
      seenTexts = body.texts || [];
      if (failRerank) return new Response('boom', { status: 500 });
      // Score the exact-ID document highest.
      const rows = seenTexts.map((txt, index) => ({
        index,
        score: txt.includes('ERR_EPIPE_7741') ? 0.99 : 0.1,
      }));
      return new Response(JSON.stringify(rows), { status: 200, headers: { 'Content-Type': 'application/json' } });
    },
  });
  rag.configureRerank(() => ({
    NOEVIA_FEATURE_RAG_RERANK: '1',
    RERANK_BACKEND: 'tei',
    RERANK_BASE_URL: 'http://127.0.0.1:18080',
  }));
  const warn = console.warn;
  console.warn = () => {};
  try {
    const reranked = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, q.query, USER));
    assert.ok(seenTexts.some((t) => t.includes('ERR_EPIPE_7741')), 'rescued hit entered reranker pool');
    assert.equal(reranked[0]?.file, 'runbook-transport.md');

    failRerank = true;
    const fallback = await withHybrid(rag, '1', () => rag.searchProject(PROJECT, q.query, USER));
    assert.equal(fallback[0]?.file, 'runbook-transport.md', 'reranker failure falls back to fused RRF order');
    assert.ok(fallback.length <= 6);
  } finally {
    console.warn = warn;
  }
});

test('Planted Fault 6: Rust/Node exact parity on tokenizer, BM25 lexical scoring, and RRF', () => {
  assert.deepEqual(
    hybrid.tokenize('Check ERR_EPIPE_7741 and SKU-9942-B on v2.4.1'),
    ['check', 'err_epipe_7741', 'err', 'epipe', '7741', 'sku-9942-b', 'sku', '9942', 'v2.4.1', 'v2'],
  );
  const docs = [
    { id: 1, file: 'runbook-transport.md', body: 'Diagnostic code ERR_EPIPE_7741 fires when the upstream socket closes mid-flush.' },
    { id: 2, file: 'infra-overview.md', body: 'Cluster nodes report periodic latency spikes during scheduled maintenance.' },
    { id: 3, file: 'finance/INV_8831_LEDGER.md', body: 'Quarterly reconciliation balances vendor disbursements against purchase orders.' },
  ];
  const lex = hybrid.scoreLexical('What causes ERR_EPIPE_7741?', docs, 10);
  assert.equal(lex.length, 1);
  assert.equal(lex[0].id, 1);
  assert.equal(lex[0].exactIdent, true);

  const dense = [{ id: 2, file: 'infra-overview.md', body: docs[1].body, score: 0.91 }];
  const fused = hybrid.fuseRrf(dense, lex, 6);
  assert.deepEqual(
    fused.map((h) => [h.file, h.score]),
    [['runbook-transport.md', 0.556], ['infra-overview.md', 0.444]],
  );

  const lexFile = hybrid.scoreLexical('INV_8831_LEDGER', docs, 10);
  assert.equal(lexFile.length, 1);
  assert.equal(lexFile[0].id, 3);
  assert.equal(lexFile[0].exactIdent, true);
});

test('Follow-up MEDIUM-1: Unicode char-class parity (Indic marks, circled letters, NEL vs BOM)', () => {
  assert.deepEqual(hybrid.tokenize('काम'), ['काम']);
  assert.deepEqual(hybrid.tokenize('ⒶⒷ'), ['ⓐⓑ']);

  const docs = [
    { id: 1, file: 'indic.md', body: 'परियोजना काम विवरण' },
    { id: 2, file: 'nel.md', body: '\uFEFFsilent\u0085fallback to legacy cipher' },
    { id: 3, file: 'bom-split.md', body: 'silent\uFEFFfallback to legacy cipher' },
  ];
  const indicHits = hybrid.scoreLexical('काम', docs, 6);
  assert.equal(indicHits.length, 1);
  assert.equal(indicHits[0].file, 'indic.md');

  const phraseHits = hybrid.scoreLexical('silent fallback to legacy cipher', docs, 6);
  assert.equal(phraseHits.length, 2);
  assert.equal(phraseHits[0].file, 'nel.md');
  assert.equal(phraseHits[0].exactIdent, true);
  assert.equal(phraseHits[1].file, 'bom-split.md');
  assert.equal(phraseHits[1].exactIdent, false);
});

dbTest('Follow-up MEDIUM-2: lexical scan keeps newest chunks (DESC) and skips oversized chunks', async () => {
  const Database = require('better-sqlite3');
  const sqliteVec = require('sqlite-vec');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-m2-'));
  const target = { profile: 'embeddinggemma-2', model: 'qa-embed-m2' };

  // (a) Row cap recency (> 4000 chunks): newest chunk retained, oldest dropped.
  const capPath = path.join(dir, 'users', USER, 'rag', 'proj-cap.db');
  fs.mkdirSync(path.dirname(capPath), { recursive: true });
  {
    const db = new Database(capPath);
    db.pragma('journal_mode = WAL');
    sqliteVec.load(db);
    db.exec(`
      CREATE TABLE chunks (id INTEGER PRIMARY KEY, file TEXT NOT NULL, chunk_no INTEGER NOT NULL,
        body TEXT NOT NULL, content_hash TEXT NOT NULL, version TEXT, direct INTEGER, kind TEXT, meta TEXT);
      CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
    `);
    const slot = slots.ensureSlot(db, target, 2);
    const ins = db.prepare(
      "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (?, ?, 0, ?, ?, 'v1', 0, 'text', NULL)",
    );
    const total = hybrid.MAX_LEXICAL_SCAN_ROWS + 5;
    const rows = [];
    db.transaction(() => {
      for (let id = 1; id <= total; id += 1) {
        const body = id === 1 ? 'OLDEST_ALPHA_0001' : (id === total ? 'NEWEST_OMEGA_4005' : `filler chunk ${id}`);
        const hash = `h-${id}`;
        ins.run(id, `f${id}.md`, body, hash);
        rows.push({ id, hash, vector: [0, 1] });
      }
      slots.writeVectors(db, slot, rows);
    })();
    db.close();
  }

  // (b) Single oversized chunk (> 8 MiB) does not block scanning valid older chunks.
  const overPath = path.join(dir, 'users', USER, 'rag', 'proj-over.db');
  {
    const db = new Database(overPath);
    db.pragma('journal_mode = WAL');
    sqliteVec.load(db);
    db.exec(`
      CREATE TABLE chunks (id INTEGER PRIMARY KEY, file TEXT NOT NULL, chunk_no INTEGER NOT NULL,
        body TEXT NOT NULL, content_hash TEXT NOT NULL, version TEXT, direct INTEGER, kind TEXT, meta TEXT);
      CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
    `);
    const slot = slots.ensureSlot(db, target, 2);
    const ins = db.prepare(
      "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (?, ?, 0, ?, ?, 'v1', 0, 'text', NULL)",
    );
    const oversized = `GIANT_SKIPPED_9902 ${'x'.repeat(hybrid.MAX_LEXICAL_SCAN_BYTES + 1024)}`;
    db.transaction(() => {
      const items = [
        [1, 'older-valid.md', 'SMALL_OLDER_9901 valid body'],
        [2, 'giant.md', oversized],
        [3, 'newer-valid.md', 'TINY_NEWER_9903 valid body'],
      ];
      for (const [id, file, body] of items) ins.run(id, file, body, `ho-${id}`);
      slots.writeVectors(db, slot, items.map(([id]) => ({ id, hash: `ho-${id}`, vector: [0, 1] })));
    })();
    db.close();
  }

  delete require.cache[require.resolve('./rag.cjs')];
  const rag = require('./rag.cjs');
  rag._test.setRagFetch(async (_url, init) => {
    const body = JSON.parse(init.body);
    return new Response(
      JSON.stringify({ data: body.input.map((_t, index) => ({ index, embedding: [1, 0] })) }),
      { status: 200, headers: { 'Content-Type': 'application/json' } },
    );
  });
  rag.init({
    dataDir: dir,
    inferenceUrl: 'http://127.0.0.1:9/v1',
    userDataDirFn: (u) => path.join(dir, 'users', u),
    userActive: (u) => u === USER,
    embeddingConfig: { active: () => ({ ...target, baseUrl: 'http://127.0.0.1:9' }) },
  });

  const newest = await withHybrid(rag, '1', () => rag.searchProject('proj-cap', 'NEWEST_OMEGA_4005', USER));
  assert.equal(newest.length, 1);
  assert.equal(newest[0].file, `f${hybrid.MAX_LEXICAL_SCAN_ROWS + 5}.md`);
  const oldest = await withHybrid(rag, '1', () => rag.searchProject('proj-cap', 'OLDEST_ALPHA_0001', USER));
  assert.deepEqual(oldest, []);

  const older = await withHybrid(rag, '1', () => rag.searchProject('proj-over', 'SMALL_OLDER_9901', USER));
  assert.equal(older.length, 1);
  assert.equal(older[0].file, 'older-valid.md');
  const newer = await withHybrid(rag, '1', () => rag.searchProject('proj-over', 'TINY_NEWER_9903', USER));
  assert.equal(newer.length, 1);
  assert.equal(newer[0].file, 'newer-valid.md');
  const giant = await withHybrid(rag, '1', () => rag.searchProject('proj-over', 'GIANT_SKIPPED_9902', USER));
  assert.deepEqual(giant, []);
});

test('Follow-up MEDIUM-3: single incidental word overlap never displaces dense top-6', () => {
  const docs = [
    { id: 1, file: 'dense-1.md', body: 'Thermal throttling ramps chassis fan RPM cleanly.' },
    { id: 2, file: 'dense-2.md', body: 'Heatsink contact pressure keeps silicon cool.' },
    { id: 3, file: 'dense-3.md', body: 'Airflow baffles direct intake air over VRMs.' },
    { id: 4, file: 'dense-4.md', body: 'Junction telemetry triggers protective frequency scaling.' },
    { id: 5, file: 'dense-5.md', body: 'Vapor chambers equalize die hotspot gradients.' },
    { id: 6, file: 'dense-6.md', body: 'Exhaust vents prevent recirculation inside rack mounts.' },
    { id: 7, file: 'unrelated-load.md', body: 'Quantized weights load sequentially from NVMe after startup.' },
  ];
  const dense = docs.slice(0, 6).map((d, i) => ({ ...d, score: 0.95 - i * 0.03 }));
  const lex = hybrid.scoreLexical('preventing processor overheating under sustained load after boot', docs, 24);
  assert.equal(lex.length, 1);
  assert.equal(lex[0].file, 'unrelated-load.md');
  assert.equal(lex[0].exactIdent, false);
  assert.equal(lex[0].multiTerm, false);

  const fused = hybrid.fuseRrf(dense, lex, 6);
  assert.deepEqual(
    fused.map((h) => h.file),
    ['dense-1.md', 'dense-2.md', 'dense-3.md', 'dense-4.md', 'dense-5.md', 'dense-6.md'],
  );
});

test('Follow-up LOW-1: scanLexicalDocs refuses unsafe slot.table / slot.map fail-closed', () => {
  let prepared = false;
  const fakeDb = { prepare: () => { prepared = true; throw new Error('should never execute SQL'); } };
  const unsafeSlots = [
    null,
    undefined,
    {},
    { table: 'vec_items; DROP TABLE chunks', map: null },
    { table: 'vec_0123456789ABCDEF', map: null },
    { table: 'chunks', map: null },
    { table: 'vec_items', map: 'vecmap_0123456789abcdef; DROP TABLE chunks' },
    { table: 'vec_items', map: 'chunks' },
    { table: 'vec_0123456789abcdef', map: 123 },
  ];
  for (const bad of unsafeSlots) {
    assert.deepEqual(hybrid.scanLexicalDocs(fakeDb, bad, '{}'), [], `expected [] for ${JSON.stringify(bad)}`);
  }
  assert.equal(prepared, false, 'unsafe slot must fail closed before db.prepare');
});

dbTest('Follow-up LOW-3(a): searchProjectWithImages with RAG_HYBRID_LEXICAL=1 keeps images isolated', async () => {
  const Database = require('better-sqlite3');
  const sqliteVec = require('sqlite-vec');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-l3img-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', `${PROJECT}.db`);
  const slot = populateDb(dbPath, FIXTURE);

  const q = FIXTURE.queries[0]; // ERR_EPIPE_7741
  const db = new Database(dbPath);
  sqliteVec.load(db);
  const imgRows = [
    [201, 'diagram-pipe.png', 'img:201', JSON.stringify({ width: 800, height: 600 }), q.embedding],
    [202, 'low-score-photo.png', 'img:202', JSON.stringify({ width: 320, height: 240 }), [0, 0, 0, 0, 0, 0, 0, 1]],
  ];
  for (const [id, file, hash, meta, vec] of imgRows) {
    db.prepare(
      "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta) VALUES (?, ?, 0, 'ERR_EPIPE_7741 image caption', ?, NULL, 0, 'image', ?)",
    ).run(id, file, hash, meta);
    db.prepare(`INSERT INTO ${slot.table} (chunk_id, embedding) VALUES (${id}, ?)`).run(slots.serializeF32(vec));
    db.prepare(`INSERT INTO ${slot.map} (chunk_id, content_hash) VALUES (?, ?)`).run(id, hash);
  }
  db.close();

  const rag = freshRag(dir, new Map([[q.query, q.embedding]]));
  const res = await withHybrid(rag, '1', () => rag.searchProjectWithImages(PROJECT, q.query, USER));
  assert.equal(res.text[0]?.file, 'runbook-transport.md');
  assert.ok(res.text.every((h) => !h.file.endsWith('.png')), 'image rows must never enter text hits');
  assert.equal(res.images.length, 1, 'low-cosine image must not be lexically rescued into images');
  assert.equal(res.images[0].file, 'diagram-pipe.png');
  assert.equal(res.indexed.length, 2);
});

dbTest('Follow-up LOW-3(b): legacy slot.map == null (vec_items) index works with hybrid rescue and isolation', async () => {
  const Database = require('better-sqlite3');
  const sqliteVec = require('sqlite-vec');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-rag-a97b-l3legacy-'));
  const dbPath = path.join(dir, 'users', USER, 'rag', 'proj-legacy.db');
  fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  const target = { profile: 'nomic-v1', model: 'qa-embed-legacy' };

  const db = new Database(dbPath);
  db.pragma('journal_mode = WAL');
  sqliteVec.load(db);
  db.exec(`
    CREATE TABLE chunks (id INTEGER PRIMARY KEY, file TEXT NOT NULL, chunk_no INTEGER NOT NULL,
      body TEXT NOT NULL, content_hash TEXT NOT NULL, version TEXT, direct INTEGER, kind TEXT, meta TEXT);
    CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
  `);
  const slot = slots.ensureSlot(db, target, 4);
  assert.equal(slot.table, 'vec_items');
  assert.equal(slot.map, null);

  const lowVec = [0, 0, 0, 1];
  const highVec = [1, 0, 0, 0];
  db.prepare("INSERT INTO chunks VALUES (1, 'legacy-doc.md', 0, 'Diagnostic LEGACY_CODE_5512 on bus 4.', 'h1', 'v1', 0, 'text', NULL)").run();
  db.prepare("INSERT INTO chunks VALUES (2, 'bus-metrics.md', 0, 'General bus metrics overview.', 'h2', 'v1', 0, 'text', NULL)").run();
  db.prepare("INSERT INTO chunks VALUES (3, 'unvec.md', 0, 'UNVECTORIZED_5513 secret', 'h3', 'v1', 0, 'text', NULL)").run();
  db.prepare("INSERT INTO chunks VALUES (4, 'direct.md', 0, 'DIRECT_5514 small file', 'h4', 'v1', 1, 'text', NULL)").run();
  db.prepare("INSERT INTO chunks VALUES (5, 'pic.png', 0, 'IMAGE_5515 caption', 'img:5', NULL, 0, 'image', '{}')").run();
  slots.writeVectors(db, slot, [
    { id: 1, hash: 'h1', vector: lowVec },
    { id: 2, hash: 'h2', vector: highVec },
    { id: 4, hash: 'h4', vector: lowVec },
    { id: 5, hash: 'img:5', vector: lowVec },
  ]);
  db.close();

  let active = true;
  const qMap = new Map([
    ['LEGACY_CODE_5512', [1, 0, 0, 0]],
    ['UNVECTORIZED_5513', [0, 1, 0, 0]],
    ['DIRECT_5514', [0, 1, 0, 0]],
    ['IMAGE_5515', [0, 1, 0, 0]],
  ]);
  delete require.cache[require.resolve('./rag.cjs')];
  const rag = require('./rag.cjs');
  rag._test.setRagFetch(async (_url, init) => {
    const body = JSON.parse(init.body);
    return new Response(
      JSON.stringify({ data: body.input.map((t, index) => ({ index, embedding: qMap.get(String(t)) || [0, 1, 0, 0] })) }),
      { status: 200, headers: { 'Content-Type': 'application/json' } },
    );
  });
  rag.init({
    dataDir: dir,
    inferenceUrl: 'http://127.0.0.1:9/v1',
    userDataDirFn: (u) => path.join(dir, 'users', u),
    userActive: (u) => active && u === USER,
    embeddingConfig: { active: () => ({ ...target, baseUrl: 'http://127.0.0.1:9' }) },
  });

  const warn = console.warn;
  console.warn = () => {};
  try {
    const off = await withHybrid(rag, undefined, () => rag.searchProject('proj-legacy', 'LEGACY_CODE_5512', USER));
    assert.ok(off.every((h) => h.file !== 'legacy-doc.md'), 'OFF must miss legacy exact ID');

    const on = await withHybrid(rag, '1', () => rag.searchProject('proj-legacy', 'LEGACY_CODE_5512', USER));
    assert.equal(on[0]?.file, 'legacy-doc.md');

    for (const forbidden of ['UNVECTORIZED_5513', 'DIRECT_5514', 'IMAGE_5515']) {
      const hits = await withHybrid(rag, '1', () => rag.searchProject('proj-legacy', forbidden, USER));
      assert.deepEqual(hits, [], `legacy slot must not leak ${forbidden}`);
    }

    // Pending delete excluded on legacy vec_items slot.
    active = false;
    rag.deleteProjectFile('proj-legacy', 'legacy-doc.md', USER);
    active = true;
    const afterDel = await withHybrid(rag, '1', () => rag.searchProject('proj-legacy', 'LEGACY_CODE_5512', USER));
    assert.ok(afterDel.every((h) => h.file !== 'legacy-doc.md'));
  } finally {
    console.warn = warn;
  }
});
