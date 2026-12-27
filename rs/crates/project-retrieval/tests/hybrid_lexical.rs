#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

//! A97b: Deterministic synthetic before/after evaluation + planted-fault tests for hybrid lexical
//! + dense vector project search (`RAG_HYBRID_LEXICAL`, strictly OFF by default).

use project_retrieval::hits::Hit;
use project_retrieval::hybrid::{
    fuse_rrf, score_lexical, DenseHit, Doc, MAX_LEXICAL_SCAN_BYTES, MAX_LEXICAL_SCAN_ROWS,
};
use project_retrieval::policy::hybrid_lexical_enabled;
use project_retrieval::rerank;
use project_retrieval::search::{
    open_index, search, search_hybrid, search_with_images, search_with_images_hybrid, slot_id,
    ImageSettings, Target, VersionCut, Versions, TOP_K,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

const FIXTURE: &str = include_str!("fixtures/hybrid-lexical-eval.v1.json");

fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn f32_blob(vec: &[f32]) -> Vec<u8> {
    vec.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn build_index_from_fixture(path: &Path, f: &Value) -> Target<'static> {
    sqlite_vec_loader::register().unwrap();
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(
        "CREATE TABLE chunks (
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
        CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);",
    )
    .unwrap();
    let profile = f["target"]["profile"].as_str().unwrap();
    let model = f["target"]["model"].as_str().unwrap();
    let dim = f["dim"].as_u64().unwrap() as usize;
    let target = Target {
        profile: Box::leak(profile.to_owned().into_boxed_str()),
        model: Box::leak(model.to_owned().into_boxed_str()),
    };
    let sid = slot_id(target);
    let vec_table = format!("vec_{sid}");
    let map_table = format!("vecmap_{sid}");
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE {vec_table} USING vec0(chunk_id INTEGER PRIMARY KEY, embedding float[{dim}]);
         CREATE TABLE {map_table} (chunk_id INTEGER PRIMARY KEY, content_hash TEXT NOT NULL);"
    ))
    .unwrap();
    conn.execute(
        "INSERT INTO vec_meta (key, value) VALUES (?, ?)",
        rusqlite::params![
            format!("slot:{sid}"),
            json!({
                "model": model,
                "profile": profile,
                "dim": dim,
                "table": vec_table,
                "map": map_table
            })
            .to_string()
        ],
    )
    .unwrap();
    for c in f["chunks"].as_array().unwrap() {
        let id = c["id"].as_i64().unwrap();
        let file = c["file"].as_str().unwrap();
        let body = c["body"].as_str().unwrap();
        let hash = sha256_hex(body);
        let ver = format!("v1-{file}");
        let emb: Vec<f32> = c["embedding"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap() as f32)
            .collect();
        conn.execute(
            "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
             VALUES (?, ?, 0, ?, ?, ?, 0, 'text', NULL)",
            rusqlite::params![id, file, body, hash, ver],
        )
        .unwrap();
        conn.execute(
            &format!("INSERT INTO {vec_table} (chunk_id, embedding) VALUES ({id}, ?)"),
            [f32_blob(&emb)],
        )
        .unwrap();
        conn.execute(
            &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (?, ?)"),
            rusqlite::params![id, hash],
        )
        .unwrap();
    }
    target
}

fn rank_of(hits: &[Hit], gold_file: &str) -> Option<usize> {
    hits.iter().position(|h| h.file == gold_file).map(|i| i + 1)
}

#[test]
fn synthetic_before_after_eval_shows_exact_word_rescue_and_zero_semantic_regression() {
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("eval.db");
    let target = build_index_from_fixture(&db_path, &f);
    let conn = open_index(&db_path).unwrap().unwrap();
    let versions = Versions::new();

    let mut exact_total = 0usize;
    let mut exact_off_hits = 0usize;
    let mut exact_on_hits = 0usize;
    let mut exact_off_rr = 0.0_f64;
    let mut exact_on_rr = 0.0_f64;

    let mut sem_total = 0usize;
    let mut sem_off_hits = 0usize;
    let mut sem_on_hits = 0usize;
    let mut sem_off_rr = 0.0_f64;
    let mut sem_on_rr = 0.0_f64;

    let mut summary_lines = Vec::new();
    for q in f["queries"].as_array().unwrap() {
        let qid = q["id"].as_str().unwrap();
        let kind = q["kind"].as_str().unwrap();
        let text = q["query"].as_str().unwrap();
        let gold = q["gold_file"].as_str().unwrap();
        let expect_off_hit = q["expect_off_hit"].as_bool().unwrap();
        let expect_on_max_rank = q["expect_on_max_rank"].as_u64().unwrap() as usize;
        let qvec: Vec<f32> = q["embedding"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap() as f32)
            .collect();

        let off_hits = search_hybrid(
            &conn,
            target,
            text,
            &qvec,
            TOP_K,
            &versions,
            VersionCut::AfterLimit,
            false,
        )
        .unwrap();
        let baseline = search(&conn, target, &qvec, TOP_K, &versions).unwrap();
        assert_eq!(off_hits, baseline, "{qid}: flag OFF must equal baseline");

        let on_hits = search_hybrid(
            &conn,
            target,
            text,
            &qvec,
            TOP_K,
            &versions,
            VersionCut::AfterLimit,
            true,
        )
        .unwrap();
        assert!(on_hits.len() <= TOP_K);
        for h in &on_hits {
            assert!(
                h.score.is_finite() && h.score > 0.0 && h.score <= 1.0,
                "{qid}: invalid score {}",
                h.score
            );
        }

        let r_off = rank_of(&off_hits, gold);
        let r_on = rank_of(&on_hits, gold);
        assert_eq!(
            r_off.is_some(),
            expect_off_hit,
            "{qid}: unexpected OFF rank {r_off:?}"
        );
        let r_on_val = r_on.unwrap_or_else(|| {
            panic!(
                "{qid}: expected {gold} in ON top-{TOP_K}, got {:?}",
                on_hits.iter().map(|h| &h.file).collect::<Vec<_>>()
            )
        });
        assert!(
            r_on_val <= expect_on_max_rank,
            "{qid}: expected ON rank <= {expect_on_max_rank}, got {r_on_val} ({:?})",
            on_hits
                .iter()
                .map(|h| (&h.file, h.score))
                .collect::<Vec<_>>()
        );

        let rr_off = r_off.map_or(0.0, |r| 1.0 / r as f64);
        let rr_on = 1.0 / r_on_val as f64;
        if kind == "exact" {
            exact_total += 1;
            if r_off.is_some() {
                exact_off_hits += 1;
            }
            exact_on_hits += 1;
            exact_off_rr += rr_off;
            exact_on_rr += rr_on;
        } else {
            sem_total += 1;
            if r_off.is_some() {
                sem_off_hits += 1;
            }
            sem_on_hits += 1;
            sem_off_rr += rr_off;
            sem_on_rr += rr_on;
        }
        summary_lines.push(format!(
            "{qid} ({kind}): OFF={r_off:?} -> ON=Some({r_on_val}) top={:?}",
            on_hits
                .iter()
                .take(3)
                .map(|h| (h.file.as_str(), h.score))
                .collect::<Vec<_>>()
        ));
    }

    let total = exact_total + sem_total;
    let off_recall = (exact_off_hits + sem_off_hits) as f64 / total as f64;
    let on_recall = (exact_on_hits + sem_on_hits) as f64 / total as f64;
    let off_mrr = (exact_off_rr + sem_off_rr) / total as f64;
    let on_mrr = (exact_on_rr + sem_on_rr) / total as f64;

    eprintln!(
        "A97b Rust Eval Summary:\n{}\nExact ({exact_total}): Recall@6 OFF={exact_off_hits}/{exact_total} -> ON={exact_on_hits}/{exact_total}, MRR OFF={:.3} -> ON={:.3}\nSemantic ({sem_total}): Recall@6 OFF={sem_off_hits}/{sem_total} -> ON={sem_on_hits}/{sem_total}, MRR OFF={:.3} -> ON={:.3}\nOverall ({total}): Recall@6 OFF={:.3} -> ON={:.3}, MRR OFF={:.3} -> ON={:.3}",
        summary_lines.join("\n"),
        exact_off_rr / exact_total as f64,
        exact_on_rr / exact_total as f64,
        sem_off_rr / sem_total as f64,
        sem_on_rr / sem_total as f64,
        off_recall,
        on_recall,
        off_mrr,
        on_mrr
    );

    assert_eq!(exact_off_hits, 0);
    assert_eq!(exact_on_hits, exact_total);
    assert_eq!(sem_off_hits, sem_total);
    assert_eq!(sem_on_hits, sem_total);
    assert!(on_mrr >= off_mrr + 0.5 - 1e-9);
}

/// Planted Fault 1: Flag OFF exact parity (default OFF; every non-truthy value stays OFF; zero
/// lexical rescue; identical hits & scores to baseline including `search_with_images`).
#[test]
fn planted_fault_1_flag_off_exact_parity() {
    for raw in [
        None,
        Some(""),
        Some("0"),
        Some("false"),
        Some("no"),
        Some("off"),
        Some("2"),
    ] {
        assert!(!hybrid_lexical_enabled(raw), "expected OFF for {raw:?}");
    }
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("off.db");
    let target = build_index_from_fixture(&db_path, &f);
    let conn = open_index(&db_path).unwrap().unwrap();
    let versions = Versions::new();
    let settings = ImageSettings::from_env(None, None);

    for q in f["queries"].as_array().unwrap() {
        let text = q["query"].as_str().unwrap();
        let qvec: Vec<f32> = q["embedding"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap() as f32)
            .collect();
        assert_eq!(
            search_hybrid(
                &conn,
                target,
                text,
                &qvec,
                TOP_K,
                &versions,
                VersionCut::AfterLimit,
                false
            )
            .unwrap(),
            search(&conn, target, &qvec, TOP_K, &versions).unwrap()
        );
        assert_eq!(
            search_with_images_hybrid(
                &conn,
                target,
                text,
                &qvec,
                TOP_K,
                &versions,
                settings,
                VersionCut::AfterLimit,
                false
            )
            .unwrap(),
            search_with_images(&conn, target, &qvec, TOP_K, &versions, settings).unwrap()
        );
    }
}

/// Planted Fault 2: Stale `file_version`, pending delete (`None`), image rows (`kind='image'`),
/// direct-inject small files (`direct=1`), and unmapped chunks NOT in `vecmap_*` must NEVER be
/// returned by the lexical pass.
#[test]
fn planted_fault_2_stale_deleted_image_direct_and_unmapped_never_leak() {
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("isolation.db");
    let target = build_index_from_fixture(&db_path, &f);
    let sid = slot_id(target);
    let vec_table = format!("vec_{sid}");
    let map_table = format!("vecmap_{sid}");

    // Plant rows that contain an exclusive unique identifier `LEAK_GUARD_9991` in forbidden states:
    {
        let rw = Connection::open(&db_path).unwrap();
        let zero_emb = f32_blob(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        // 1) Image row with a vector in the active slot: must be excluded by kind='text'.
        rw.execute(
            "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
             VALUES (101, 'img-leak.png', 0, 'LEAK_GUARD_9991 caption', 'img:aaaa', NULL, 0, 'image', '{}')",
            [],
        )
        .unwrap();
        rw.execute(
            &format!("INSERT INTO {vec_table} (chunk_id, embedding) VALUES (101, ?)"),
            [&zero_emb],
        )
        .unwrap();
        rw.execute(
            &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (101, 'img:aaaa')"),
            [],
        )
        .unwrap();
        // 2) Direct-inject small file (`direct = 1`): never embedded / never returned by RAG search.
        rw.execute(
            "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
             VALUES (102, 'small-direct.md', 0, 'LEAK_GUARD_9991 small file', 'h102', 'v1', 1, 'text', NULL)",
            [],
        )
        .unwrap();
        rw.execute(
            &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (102, 'h102')"),
            [],
        )
        .unwrap();
        // 3) Unmapped text chunk (no row in vecmap / mismatched hash): outside live vec_meta slot.
        rw.execute(
            "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
             VALUES (103, 'unmapped.md', 0, 'LEAK_GUARD_9991 unmapped row', 'h103', 'v1', 0, 'text', NULL)",
            [],
        )
        .unwrap();
        rw.execute(
            &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (103, 'wrong-hash')"),
            [],
        )
        .unwrap();
    }

    let conn = open_index(&db_path).unwrap().unwrap();
    let qvec = [0.98_f32, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

    // None of the planted forbidden rows may appear for LEAK_GUARD_9991:
    let leak_hits = search_hybrid(
        &conn,
        target,
        "LEAK_GUARD_9991",
        &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        TOP_K,
        &Versions::new(),
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(
        leak_hits.is_empty(),
        "forbidden rows leaked into lexical results: {leak_hits:?}"
    );

    // Pending re-index (stale file_version): `runbook-transport.md` wants `v2-new`, stored is `v1-runbook-transport.md`.
    let mut versions = Versions::new();
    versions.insert("runbook-transport.md".into(), Some("v2-new".into()));
    let stale_hits = search_hybrid(
        &conn,
        target,
        "ERR_EPIPE_7741",
        &qvec,
        TOP_K,
        &versions,
        VersionCut::AfterLimit,
        true,
    )
    .unwrap();
    assert!(
        stale_hits.iter().all(|h| h.file != "runbook-transport.md"),
        "stale-version chunk leaked: {stale_hits:?}"
    );

    // Pending delete (`None`): `parts-catalog-b.md` is being deleted.
    let mut del_versions = Versions::new();
    del_versions.insert("parts-catalog-b.md".into(), None);
    let del_hits = search_hybrid(
        &conn,
        target,
        "SKU-9942-B",
        &[0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        TOP_K,
        &del_versions,
        VersionCut::AfterLimit,
        true,
    )
    .unwrap();
    assert!(
        del_hits.iter().all(|h| h.file != "parts-catalog-b.md"),
        "pending-delete chunk leaked: {del_hits:?}"
    );
}

/// Planted Fault 3: Punctuation-only / empty / whitespace / stopwords-only / huge-query inputs
/// return cleanly without panics, NaN, or division-by-zero.
#[test]
fn planted_fault_3_degenerate_and_huge_queries_are_safe() {
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("degenerate.db");
    let target = build_index_from_fixture(&db_path, &f);
    let conn = open_index(&db_path).unwrap().unwrap();
    let versions = Versions::new();
    // Orthogonal query vector so cosine < 0.3 for all chunks:
    let ortho = [0.0_f32; 8];

    let huge_punct = "?!@# --- ___ ... ".repeat(10_000);
    for q in [
        "",
        "   \t\r\n  ",
        "!!!???...---___",
        "the and is of in on",
        &huge_punct,
    ] {
        let hits = search_hybrid(
            &conn,
            target,
            q,
            &ortho,
            TOP_K,
            &versions,
            VersionCut::InSql,
            true,
        )
        .unwrap();
        assert!(
            hits.is_empty(),
            "expected empty hits for degenerate query len={}",
            q.len()
        );
    }

    // Huge valid query with repeated identifier: capped safely, finite scores, rescues target.
    let huge_valid = format!("{} ERR_EPIPE_7741", "fillerword ".repeat(300));
    let hits = search_hybrid(
        &conn,
        target,
        &huge_valid,
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(hits
        .iter()
        .all(|h| h.score.is_finite() && h.score > 0.0 && h.score <= 1.0));
    // When identifier is within MAX_QUERY_CHARS (2000), it rescues cleanly:
    let huge_prefix = format!("ERR_EPIPE_7741 {}", "x".repeat(50_000));
    let hits2 = search_hybrid(
        &conn,
        target,
        &huge_prefix,
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert_eq!(
        hits2.first().map(|h| h.file.as_str()),
        Some("runbook-transport.md")
    );

    // Verify scan constants are sane positive caps.
    const { assert!(MAX_LEXICAL_SCAN_ROWS >= 1_000) };
    const { assert!(MAX_LEXICAL_SCAN_BYTES >= 1024 * 1024) };
}

/// Planted Fault 4: Cross-project isolation — chunks from Project B's DB never bleed into
/// Project A's hybrid search.
#[test]
fn planted_fault_4_cross_project_isolation() {
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut fa = f.clone();
    fa["chunks"] = json!([{
        "id": 1,
        "file": "alpha.md",
        "body": "Project Alpha secret marker ALPHA_X4410",
        "embedding": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]
    }]);
    let mut fb = f.clone();
    fb["chunks"] = json!([{
        "id": 1,
        "file": "beta.md",
        "body": "Project Beta secret marker BETA_Y8820",
        "embedding": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]
    }]);
    let path_a = dir.path().join("proj-alpha.db");
    let path_b = dir.path().join("proj-beta.db");
    let target = build_index_from_fixture(&path_a, &fa);
    let _ = build_index_from_fixture(&path_b, &fb);

    let conn_a = open_index(&path_a).unwrap().unwrap();
    let conn_b = open_index(&path_b).unwrap().unwrap();
    let ortho = [0.0_f32; 8];
    let v = Versions::new();

    let a_for_b = search_hybrid(
        &conn_a,
        target,
        "BETA_Y8820",
        &ortho,
        TOP_K,
        &v,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(a_for_b.is_empty(), "Project B leaked into Project A");
    let b_for_a = search_hybrid(
        &conn_b,
        target,
        "ALPHA_X4410",
        &ortho,
        TOP_K,
        &v,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(b_for_a.is_empty(), "Project A leaked into Project B");

    let a_for_a = search_hybrid(
        &conn_a,
        target,
        "ALPHA_X4410",
        &ortho,
        TOP_K,
        &v,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert_eq!(a_for_a.len(), 1);
    assert_eq!(a_for_a[0].file, "alpha.md");
}

/// Planted Fault 5: Exact-word rescue feeds cleanly into the reranker pool (width 12) and
/// degrades cleanly to fused RRF top-6 when reranker falls back (`None`).
#[test]
fn planted_fault_5_exact_word_rescue_feeds_reranker_and_degrades_cleanly() {
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("rerank.db");
    let target = build_index_from_fixture(&db_path, &f);
    let conn = open_index(&db_path).unwrap().unwrap();
    let versions = Versions::new();

    // Query `q_err_code`: gold `runbook-transport.md` misses cosine floor (< 0.3), while 6 distractors pass.
    let qvec = [0.98_f32, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let pool = search_hybrid(
        &conn,
        target,
        "What causes ERR_EPIPE_7741?",
        &qvec,
        12,
        &versions,
        VersionCut::AfterLimit,
        true,
    )
    .unwrap();
    assert!(pool.len() >= 2 && pool.len() <= 12);
    assert_eq!(pool[0].file, "runbook-transport.md");

    // When reranker succeeds and ranks item 0 highest:
    let mut scores = vec![0.1; pool.len()];
    scores[0] = 0.99;
    let kept = rerank::merge(pool.clone(), 3, Some(rerank::order(&scores)));
    assert_eq!(kept.len(), 3);
    assert_eq!(kept[0].file, "runbook-transport.md");

    // When reranker times out / fails (`None`): falls back to fused top-6, still preserving the rescued hit!
    let fallback = rerank::merge(pool, 3, None);
    assert_eq!(fallback.len(), TOP_K);
    assert_eq!(fallback[0].file, "runbook-transport.md");
}

/// Planted Fault 6: Pure unit parity check on exact lexical + RRF output (matched verbatim by
/// `core/server/rag-hybrid-lexical.test.cjs` on the exact same inputs).
#[test]
fn planted_fault_6_deterministic_rrf_parity_vector() {
    let docs = [
        Doc {
            id: 1,
            file: "runbook-transport.md",
            body: "Diagnostic code ERR_EPIPE_7741 fires when the upstream socket closes mid-flush.",
        },
        Doc {
            id: 2,
            file: "infra-overview.md",
            body: "Cluster nodes report periodic latency spikes during scheduled maintenance.",
        },
        Doc {
            id: 3,
            file: "finance/INV_8831_LEDGER.md",
            body: "Quarterly reconciliation balances vendor disbursements against purchase orders.",
        },
    ];
    let lex = score_lexical("What causes ERR_EPIPE_7741?", &docs, 10);
    assert_eq!(lex.len(), 1);
    assert_eq!(lex[0].id, 1);
    assert!(lex[0].exact_ident);

    let dense = vec![DenseHit {
        id: 2,
        file: "infra-overview.md".into(),
        body: docs[1].body.into(),
        score: 0.91,
    }];
    let fused = fuse_rrf(&dense, &lex, 6);
    assert_eq!(
        fused
            .iter()
            .map(|h| (h.file.as_str(), h.score))
            .collect::<Vec<_>>(),
        vec![
            ("runbook-transport.md", 0.556),
            ("infra-overview.md", 0.444)
        ]
    );

    let lex_file = score_lexical("INV_8831_LEDGER", &docs, 10);
    assert_eq!(lex_file.len(), 1);
    assert_eq!(lex_file[0].id, 3);
    assert!(lex_file[0].exact_ident);
}
