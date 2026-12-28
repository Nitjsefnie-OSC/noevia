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
    fuse_rrf, score_lexical, tokenize, DenseHit, Doc, MAX_LEXICAL_SCAN_BYTES, MAX_LEXICAL_SCAN_ROWS,
};
use project_retrieval::policy::hybrid_lexical_enabled;
use project_retrieval::rerank;
use project_retrieval::search::{
    open_index, search, search_hybrid, search_images_only, search_with_images,
    search_with_images_hybrid, slot_id, ImageSettings, Target, VersionCut, Versions, TOP_K,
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

    // MEDIUM-3 regression assertions on the fixture's semantic queries:
    // q_sem_outage ("after" is now a stopword): zero lexical distractors (infra-alerts.md gone).
    let q_outage = f["queries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == "q_sem_outage")
        .unwrap();
    let q_outage_vec: Vec<f32> = q_outage["embedding"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap() as f32)
        .collect();
    let outage_hits = search_hybrid(
        &conn,
        target,
        q_outage["query"].as_str().unwrap(),
        &q_outage_vec,
        TOP_K,
        &versions,
        VersionCut::AfterLimit,
        true,
    )
    .unwrap();
    assert_eq!(
        outage_hits
            .iter()
            .map(|h| (h.file.as_str(), h.score))
            .collect::<Vec<_>>(),
        vec![("dr-playbook.md", 0.444)]
    );

    // q_sem_thermal: single incidental word "load" scores 0.356 (strictly below dense #2 0.437..#6 0.411).
    let q_thermal = f["queries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == "q_sem_thermal")
        .unwrap();
    let q_thermal_vec: Vec<f32> = q_thermal["embedding"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap() as f32)
        .collect();
    let thermal_hits = search_hybrid(
        &conn,
        target,
        q_thermal["query"].as_str().unwrap(),
        &q_thermal_vec,
        TOP_K,
        &versions,
        VersionCut::AfterLimit,
        true,
    )
    .unwrap();
    assert_eq!(
        thermal_hits
            .iter()
            .map(|h| (h.file.as_str(), h.score))
            .collect::<Vec<_>>(),
        vec![("chassis-airflow.md", 0.444), ("ml-serving-b.md", 0.356)]
    );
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

/// MEDIUM-1: Unicode char-class parity (Indic Other_Alphabetic vowel marks, circled letters,
/// U+0085 NEL as whitespace, U+FEFF BOM NOT whitespace). Matched verbatim by Node tests.
#[test]
fn followup_medium_1_unicode_char_class_parity() {
    assert_eq!(tokenize("काम"), vec!["काम"]);
    assert_eq!(tokenize("ⒶⒷ"), vec!["ⓐⓑ"]);

    let docs = [
        Doc {
            id: 1,
            file: "indic.md",
            body: "परियोजना काम विवरण",
        },
        Doc {
            id: 2,
            file: "nel.md",
            body: "\u{FEFF}silent\u{0085}fallback to legacy cipher",
        },
        Doc {
            id: 3,
            file: "bom-split.md",
            body: "silent\u{FEFF}fallback to legacy cipher",
        },
    ];

    let indic_hits = score_lexical("काम", &docs, 6);
    assert_eq!(indic_hits.len(), 1);
    assert_eq!(indic_hits[0].file, "indic.md");

    // Exact phrase match treats U+0085 as whitespace (exact_ident = true), while U+FEFF between
    // words is NOT whitespace so `bom-split.md` does NOT get an exact phrase match.
    let phrase_hits = score_lexical("silent fallback to legacy cipher", &docs, 6);
    assert_eq!(phrase_hits.len(), 2);
    assert_eq!(phrase_hits[0].file, "nel.md");
    assert!(phrase_hits[0].exact_ident);
    assert_eq!(phrase_hits[1].file, "bom-split.md");
    assert!(!phrase_hits[1].exact_ident);
}

/// MEDIUM-2: Lexical scan prioritizes newest chunks (`ORDER BY c.id DESC LIMIT 4000`) and skips
/// single oversized chunks (`continue` instead of `break`) within the 8 MiB cumulative budget.
#[test]
fn followup_medium_2_scan_recency_and_oversized_chunk_skip() {
    sqlite_vec_loader::register().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let target = Target {
        profile: "embeddinggemma-2",
        model: "qa-embed-m2",
    };
    let sid = slot_id(target);
    let vec_table = format!("vec_{sid}");
    let map_table = format!("vecmap_{sid}");

    // (a) > MAX_LEXICAL_SCAN_ROWS chunks: newest chunks are retained, oldest beyond cap dropped.
    let cap_path = dir.path().join("cap.db");
    {
        let mut conn = Connection::open(&cap_path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE chunks (id INTEGER PRIMARY KEY, file TEXT NOT NULL, chunk_no INTEGER NOT NULL,
             body TEXT NOT NULL, content_hash TEXT NOT NULL, version TEXT, direct INTEGER, kind TEXT, meta TEXT);
             CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE VIRTUAL TABLE {vec_table} USING vec0(chunk_id INTEGER PRIMARY KEY, embedding float[2]);
             CREATE TABLE {map_table} (chunk_id INTEGER PRIMARY KEY, content_hash TEXT NOT NULL);"
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO vec_meta (key, value) VALUES (?, ?)",
            rusqlite::params![
                format!("slot:{sid}"),
                json!({"model": target.model, "profile": target.profile, "dim": 2, "table": vec_table, "map": map_table}).to_string()
            ],
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        let emb = f32_blob(&[0.0, 1.0]);
        let total = MAX_LEXICAL_SCAN_ROWS + 5;
        for id in 1..=total {
            let file = format!("f{id}.md");
            let body = if id == 1 {
                "OLDEST_ALPHA_0001".to_owned()
            } else if id == total {
                "NEWEST_OMEGA_4005".to_owned()
            } else {
                format!("filler chunk {id}")
            };
            let hash = format!("h-{id}");
            tx.execute(
                "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
                 VALUES (?, ?, 0, ?, ?, 'v1', 0, 'text', NULL)",
                rusqlite::params![id as i64, file, body, hash],
            )
            .unwrap();
            tx.execute(
                &format!("INSERT INTO {vec_table} (chunk_id, embedding) VALUES ({id}, ?)"),
                [&emb],
            )
            .unwrap();
            tx.execute(
                &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (?, ?)"),
                rusqlite::params![id as i64, hash],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let cap_conn = open_index(&cap_path).unwrap().unwrap();
    let ortho = [1.0_f32, 0.0];
    let versions = Versions::new();
    let newest = search_hybrid(
        &cap_conn,
        target,
        "NEWEST_OMEGA_4005",
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert_eq!(newest.len(), 1);
    assert_eq!(newest[0].file, format!("f{}.md", MAX_LEXICAL_SCAN_ROWS + 5));
    let oldest = search_hybrid(
        &cap_conn,
        target,
        "OLDEST_ALPHA_0001",
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(
        oldest.is_empty(),
        "oldest chunk past DESC row cap should be dropped, got {oldest:?}"
    );

    // (b) Single oversized chunk (> 8 MiB) does not block scanning valid older chunks.
    let over_path = dir.path().join("oversized.db");
    {
        let conn = Connection::open(&over_path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE chunks (id INTEGER PRIMARY KEY, file TEXT NOT NULL, chunk_no INTEGER NOT NULL,
             body TEXT NOT NULL, content_hash TEXT NOT NULL, version TEXT, direct INTEGER, kind TEXT, meta TEXT);
             CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE VIRTUAL TABLE {vec_table} USING vec0(chunk_id INTEGER PRIMARY KEY, embedding float[2]);
             CREATE TABLE {map_table} (chunk_id INTEGER PRIMARY KEY, content_hash TEXT NOT NULL);"
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO vec_meta (key, value) VALUES (?, ?)",
            rusqlite::params![
                format!("slot:{sid}"),
                json!({"model": target.model, "profile": target.profile, "dim": 2, "table": vec_table, "map": map_table}).to_string()
            ],
        )
        .unwrap();
        let emb = f32_blob(&[0.0, 1.0]);
        let oversized_body = format!(
            "GIANT_SKIPPED_9902 {}",
            "x".repeat(MAX_LEXICAL_SCAN_BYTES + 1024)
        );
        for (id, file, body) in [
            (1_i64, "older-valid.md", "SMALL_OLDER_9901 valid body"),
            (2_i64, "giant.md", oversized_body.as_str()),
            (3_i64, "newer-valid.md", "TINY_NEWER_9903 valid body"),
        ] {
            let hash = format!("ho-{id}");
            conn.execute(
                "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
                 VALUES (?, ?, 0, ?, ?, 'v1', 0, 'text', NULL)",
                rusqlite::params![id, file, body, hash],
            )
            .unwrap();
            conn.execute(
                &format!("INSERT INTO {vec_table} (chunk_id, embedding) VALUES ({id}, ?)"),
                [&emb],
            )
            .unwrap();
            conn.execute(
                &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (?, ?)"),
                rusqlite::params![id, hash],
            )
            .unwrap();
        }
    }
    let over_conn = open_index(&over_path).unwrap().unwrap();
    let older_hit = search_hybrid(
        &over_conn,
        target,
        "SMALL_OLDER_9901",
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert_eq!(older_hit.len(), 1);
    assert_eq!(older_hit[0].file, "older-valid.md");

    let newer_hit = search_hybrid(
        &over_conn,
        target,
        "TINY_NEWER_9903",
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert_eq!(newer_hit.len(), 1);
    assert_eq!(newer_hit[0].file, "newer-valid.md");

    let giant_hit = search_hybrid(
        &over_conn,
        target,
        "GIANT_SKIPPED_9902",
        &ortho,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(giant_hit.is_empty(), "oversized chunk must be skipped");
}

/// MEDIUM-3: On a multi-hit semantic query with 6 dense hits, an unrelated chunk matching a
/// single incidental word (or new stopword) never displaces dense ranks #2..#6.
#[test]
fn followup_medium_3_single_incidental_overlap_never_displaces_dense_top6() {
    let docs = [
        Doc {
            id: 1,
            file: "dense-1.md",
            body: "Thermal throttling ramps chassis fan RPM cleanly.",
        },
        Doc {
            id: 2,
            file: "dense-2.md",
            body: "Heatsink contact pressure keeps silicon cool.",
        },
        Doc {
            id: 3,
            file: "dense-3.md",
            body: "Airflow baffles direct intake air over VRMs.",
        },
        Doc {
            id: 4,
            file: "dense-4.md",
            body: "Junction telemetry triggers protective frequency scaling.",
        },
        Doc {
            id: 5,
            file: "dense-5.md",
            body: "Vapor chambers equalize die hotspot gradients.",
        },
        Doc {
            id: 6,
            file: "dense-6.md",
            body: "Exhaust vents prevent recirculation inside rack mounts.",
        },
        Doc {
            id: 7,
            file: "unrelated-load.md",
            body: "Quantized weights load sequentially from NVMe after startup.",
        },
    ];
    let dense: Vec<DenseHit> = docs[..6]
        .iter()
        .enumerate()
        .map(|(i, d)| DenseHit {
            id: d.id,
            file: d.file.to_owned(),
            body: d.body.to_owned(),
            score: 0.95 - (i as f64) * 0.03,
        })
        .collect();
    let lex = score_lexical(
        "preventing processor overheating under sustained load after boot",
        &docs,
        24,
    );
    assert_eq!(lex.len(), 1);
    assert_eq!(lex[0].file, "unrelated-load.md");
    assert!(!lex[0].exact_ident);
    assert!(!lex[0].multi_term);

    let fused = fuse_rrf(&dense, &lex, TOP_K);
    assert_eq!(
        fused.iter().map(|h| h.file.as_str()).collect::<Vec<_>>(),
        vec![
            "dense-1.md",
            "dense-2.md",
            "dense-3.md",
            "dense-4.md",
            "dense-5.md",
            "dense-6.md"
        ]
    );
}

/// LOW-3(a): `search_with_images_hybrid(..., hybrid = true)` rescues exact text hits while keeping
/// image rows strictly isolated from text lexical scoring and honoring image score/top_k limits.
#[test]
fn followup_low_3_search_with_images_hybrid_on_and_images_only() {
    let f: Value = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("with-images.db");
    let target = build_index_from_fixture(&db_path, &f);
    let sid = slot_id(target);
    let vec_table = format!("vec_{sid}");
    let map_table = format!("vecmap_{sid}");

    let qvec = [0.98_f32, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    {
        let rw = Connection::open(&db_path).unwrap();
        // High-cosine image + low-cosine image, BOTH carrying exact marker `ERR_EPIPE_7741` in body.
        let high_img = f32_blob(&[0.98, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let mid_img = f32_blob(&[0.75, 0.15, 0.0, 0.0, 0.0, 0.0, 0.0, 0.64]);
        let low_img = f32_blob(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        for (id, file, hash, meta, emb) in [
            (
                201_i64,
                "diagram-pipe.png",
                "img:201",
                r#"{"width":800,"height":600}"#,
                &high_img,
            ),
            (
                202_i64,
                "diagram-pipe-2.png",
                "img:202",
                r#"{"width":640,"height":480}"#,
                &mid_img,
            ),
            (
                203_i64,
                "low-score-photo.png",
                "img:203",
                r#"{"width":320,"height":240}"#,
                &low_img,
            ),
        ] {
            rw.execute(
                "INSERT INTO chunks (id, file, chunk_no, body, content_hash, version, direct, kind, meta)
                 VALUES (?, ?, 0, 'ERR_EPIPE_7741 image caption', ?, NULL, 0, 'image', ?)",
                rusqlite::params![id, file, hash, meta],
            )
            .unwrap();
            rw.execute(
                &format!("INSERT INTO {vec_table} (chunk_id, embedding) VALUES ({id}, ?)"),
                [emb],
            )
            .unwrap();
            rw.execute(
                &format!("INSERT INTO {map_table} (chunk_id, content_hash) VALUES (?, ?)"),
                rusqlite::params![id, hash],
            )
            .unwrap();
        }
    }

    let conn = open_index(&db_path).unwrap().unwrap();
    let settings = ImageSettings::from_env(Some("1"), Some("0.5"));
    let res = search_with_images_hybrid(
        &conn,
        target,
        "What causes ERR_EPIPE_7741?",
        &qvec,
        TOP_K,
        &Versions::new(),
        settings,
        VersionCut::AfterLimit,
        true,
    )
    .unwrap();

    // Text half rescues runbook-transport.md and NEVER contains any image row.
    assert_eq!(
        res.text.first().map(|h| h.file.as_str()),
        Some("runbook-transport.md")
    );
    assert!(res.text.iter().all(|h| !h.file.ends_with(".png")));
    // Image half honors top_k=1 and min_score=0.5 (low-score-photo.png is NOT lexically rescued).
    assert_eq!(res.images.len(), 1);
    assert_eq!(res.images[0].row.file, "diagram-pipe.png");
    assert_eq!(res.indexed.len(), 3);

    // LOW-2 helper check: `search_images_only` returns identical images & indexed with empty text.
    let img_only = search_images_only(&conn, target, &qvec, settings).unwrap();
    assert!(img_only.text.is_empty());
    assert_eq!(img_only.images, res.images);
    assert_eq!(img_only.indexed, res.indexed);
}

/// LOW-3(b): Legacy `slot.map == None` (`vec_items`) index works with hybrid lexical rescue while
/// preserving unvectorized/direct/image/stale/delete isolation.
#[test]
fn followup_low_3_legacy_vec_items_slot_without_map() {
    sqlite_vec_loader::register().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy-vec-items.db");
    let target = Target {
        profile: "nomic-v1",
        model: "qa-embed-legacy",
    };
    let sid = slot_id(target);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(
            "CREATE TABLE chunks (
                id INTEGER PRIMARY KEY,
                file TEXT NOT NULL,
                chunk_no INTEGER NOT NULL,
                body TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                version TEXT,
                direct INTEGER,
                kind TEXT,
                meta TEXT
            );
            CREATE TABLE vec_meta (key TEXT PRIMARY KEY, value TEXT);
            CREATE VIRTUAL TABLE vec_items USING vec0(chunk_id INTEGER PRIMARY KEY, embedding float[4]);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO vec_meta (key, value) VALUES (?, ?)",
            rusqlite::params![
                format!("slot:{sid}"),
                json!({
                    "model": target.model,
                    "profile": target.profile,
                    "dim": 4,
                    "table": "vec_items",
                    "map": null
                })
                .to_string()
            ],
        )
        .unwrap();
        let low_emb = f32_blob(&[0.0, 0.0, 0.0, 1.0]);
        let high_emb = f32_blob(&[1.0, 0.0, 0.0, 0.0]);
        // id=1: valid legacy text chunk with exact ID, low cosine.
        conn.execute(
            "INSERT INTO chunks VALUES (1, 'legacy-doc.md', 0, 'Diagnostic LEGACY_CODE_5512 on bus 4.', 'h1', 'v1', 0, 'text', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO vec_items (chunk_id, embedding) VALUES (1, ?)",
            [&low_emb],
        )
        .unwrap();
        // id=2: dense distractor in vec_items.
        conn.execute(
            "INSERT INTO chunks VALUES (2, 'bus-metrics.md', 0, 'General bus metrics overview.', 'h2', 'v1', 0, 'text', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO vec_items (chunk_id, embedding) VALUES (2, ?)",
            [&high_emb],
        )
        .unwrap();
        // id=3: NOT in vec_items -> must never leak.
        conn.execute(
            "INSERT INTO chunks VALUES (3, 'unvec.md', 0, 'UNVECTORIZED_5513 secret', 'h3', 'v1', 0, 'text', NULL)",
            [],
        )
        .unwrap();
        // id=4: direct=1 in vec_items -> must never leak.
        conn.execute(
            "INSERT INTO chunks VALUES (4, 'direct.md', 0, 'DIRECT_5514 small file', 'h4', 'v1', 1, 'text', NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO vec_items (chunk_id, embedding) VALUES (4, ?)",
            [&low_emb],
        )
        .unwrap();
        // id=5: kind='image' in vec_items -> must never leak.
        conn.execute(
            "INSERT INTO chunks VALUES (5, 'pic.png', 0, 'IMAGE_5515 caption', 'img:5', NULL, 0, 'image', '{}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO vec_items (chunk_id, embedding) VALUES (5, ?)",
            [&low_emb],
        )
        .unwrap();
    }

    let conn = open_index(&db_path).unwrap().unwrap();
    let qvec = [1.0_f32, 0.0, 0.0, 0.0];
    let versions = Versions::new();

    // OFF misses LEGACY_CODE_5512.
    let off = search_hybrid(
        &conn,
        target,
        "LEGACY_CODE_5512",
        &qvec,
        TOP_K,
        &versions,
        VersionCut::InSql,
        false,
    )
    .unwrap();
    assert!(off.iter().all(|h| h.file != "legacy-doc.md"));

    // ON rescues LEGACY_CODE_5512 at #1.
    let on = search_hybrid(
        &conn,
        target,
        "LEGACY_CODE_5512",
        &qvec,
        TOP_K,
        &versions,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert_eq!(on.first().map(|h| h.file.as_str()), Some("legacy-doc.md"));

    // Forbidden rows never leak.
    let ortho = [0.0_f32, 1.0, 0.0, 0.0];
    for forbidden in ["UNVECTORIZED_5513", "DIRECT_5514", "IMAGE_5515"] {
        let hits = search_hybrid(
            &conn,
            target,
            forbidden,
            &ortho,
            TOP_K,
            &versions,
            VersionCut::InSql,
            true,
        )
        .unwrap();
        assert!(hits.is_empty(), "legacy slot leaked {forbidden}: {hits:?}");
    }

    // Pending delete and stale version are excluded on legacy vec_items too.
    let mut del = Versions::new();
    del.insert("legacy-doc.md".into(), None);
    let after_del = search_hybrid(
        &conn,
        target,
        "LEGACY_CODE_5512",
        &ortho,
        TOP_K,
        &del,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(after_del.is_empty());

    let mut stale = Versions::new();
    stale.insert("legacy-doc.md".into(), Some("v2".into()));
    let after_stale = search_hybrid(
        &conn,
        target,
        "LEGACY_CODE_5512",
        &ortho,
        TOP_K,
        &stale,
        VersionCut::InSql,
        true,
    )
    .unwrap();
    assert!(after_stale.is_empty());
}
