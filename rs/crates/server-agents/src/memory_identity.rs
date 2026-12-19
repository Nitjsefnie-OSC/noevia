//! Wave 4 Mechanic 4: Lazy-DDL SQLite Store for Competitive 3-Tier Memory, Write-Once Liminal
//! One-Liners, Empirical Self-Beliefs, Learned-Trait Proposals, and Locked-Core Integrity Alerts.
//!
//! Hard invariants:
//! 1. **Zero DDL when `NOEVIA_MEMORY_IDENTITY_V1=0`:** Read paths check `sqlite_master` first and
//!    return empty defaults without creating any table. Tables are created lazily only on the
//!    first flag-ON write.
//! 2. **Strict per-user isolation:** Every read, write, and CAS transition scopes by `user_id`.
//! 3. **DB-level Liminal write-once immutability:** Attempting to change `sentence` or
//!    `sentence_sha256` for an existing `(user_id, id)` fails closed with
//!    `MemoryStoreError::LiminalImmutableViolation` and rolls back the entire `IMMEDIATE` tx.
//! 4. **Atomic single-transaction night consolidation & single-winner CAS trait approval.**

use crate::{Result, Store};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::{HashMap, HashSet};

const MEMORY_TABLES: [&str; 5] = [
    "agent_memory_tiers",
    "agent_liminal_memories",
    "agent_self_beliefs",
    "agent_learned_traits",
    "agent_memory_meta",
];

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1 LIMIT 1",
            params![name],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn ensure_memory_identity_schema_in(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_memory_tiers (
            user_id TEXT NOT NULL,
            tier TEXT NOT NULL,
            id TEXT NOT NULL,
            text TEXT NOT NULL,
            kind TEXT NOT NULL,
            strength REAL NOT NULL,
            recalled INTEGER NOT NULL,
            distinct_recall_days INTEGER NOT NULL,
            recall_days_json TEXT NOT NULL,
            since_ms INTEGER NOT NULL,
            last_recalled_ms INTEGER NOT NULL,
            provenance TEXT NOT NULL CHECK (provenance IN ('local', 'owner', 'synthetic')),
            PRIMARY KEY (user_id, tier, id)
        );
        CREATE INDEX IF NOT EXISTS idx_agent_memory_tiers_user_tier
            ON agent_memory_tiers (user_id, tier);

        CREATE TABLE IF NOT EXISTS agent_liminal_memories (
            user_id TEXT NOT NULL,
            id TEXT NOT NULL,
            sentence TEXT NOT NULL,
            sentence_sha256 TEXT NOT NULL,
            kind TEXT NOT NULL,
            origin_since_ms INTEGER NOT NULL,
            distilled_at_ms INTEGER NOT NULL,
            resurfaced_count INTEGER NOT NULL DEFAULT 0,
            last_resurfaced_ms INTEGER,
            provenance TEXT NOT NULL CHECK (provenance IN ('local', 'owner', 'synthetic')),
            PRIMARY KEY (user_id, id)
        );
        CREATE INDEX IF NOT EXISTS idx_agent_liminal_user
            ON agent_liminal_memories (user_id, distilled_at_ms DESC);

        CREATE TABLE IF NOT EXISTS agent_self_beliefs (
            user_id TEXT NOT NULL,
            id TEXT NOT NULL,
            text TEXT NOT NULL,
            success_evidence INTEGER NOT NULL,
            failure_evidence INTEGER NOT NULL,
            wilson_lower REAL NOT NULL,
            distinct_nights INTEGER NOT NULL,
            provenance TEXT NOT NULL CHECK (provenance IN ('local', 'owner', 'synthetic')),
            updated_at_ms INTEGER NOT NULL,
            PRIMARY KEY (user_id, id)
        );
        CREATE INDEX IF NOT EXISTS idx_agent_self_beliefs_user
            ON agent_self_beliefs (user_id, wilson_lower DESC);

        CREATE TABLE IF NOT EXISTS agent_learned_traits (
            user_id TEXT NOT NULL,
            id TEXT NOT NULL,
            text TEXT NOT NULL,
            evidence_nights INTEGER NOT NULL,
            source_dates_json TEXT NOT NULL,
            provenance TEXT NOT NULL CHECK (provenance IN ('local', 'owner', 'synthetic')),
            status TEXT NOT NULL,
            added_at_ms INTEGER NOT NULL,
            decided_at_ms INTEGER,
            approved_by TEXT,
            PRIMARY KEY (user_id, id)
        );
        CREATE INDEX IF NOT EXISTS idx_agent_learned_traits_user_status
            ON agent_learned_traits (user_id, status, added_at_ms DESC);

        CREATE TABLE IF NOT EXISTS agent_memory_meta (
            user_id TEXT PRIMARY KEY,
            cursor_journal_date TEXT,
            evicted_total INTEGER NOT NULL DEFAULT 0,
            tos_provenance_blocked INTEGER NOT NULL DEFAULT 0,
            last_consolidation_at_ms INTEGER,
            last_diff_md TEXT,
            last_locked_core_sha256 TEXT,
            integrity_alert_text TEXT,
            integrity_alert_at_ms INTEGER
        );",
    )?;
    Ok(())
}

fn audit_memory_in(
    conn: &Connection,
    user: &str,
    now_ms: i64,
    action: &str,
    target: Option<&str>,
    outcome: &str,
    detail_code: Option<&str>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO audit (user_id, at, run_id, actor, action, target, outcome, detail_code)
         VALUES (?1, ?2, NULL, 'memory_identity', ?3, ?4, ?5, ?6)",
        params![user, now_ms, action, target, outcome, detail_code],
    )?;
    Ok(())
}

/// Persisted Short/Long tier row.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredMemoryTierRow {
    pub tier: String,
    pub id: String,
    pub text: String,
    pub kind: String,
    pub strength: f64,
    pub recalled: u32,
    pub distinct_recall_days: u32,
    pub recall_days: Vec<String>,
    pub since_ms: i64,
    pub last_recalled_ms: i64,
    pub provenance: String,
}

/// Persisted write-once Liminal one-liner row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLiminalRow {
    pub id: String,
    pub sentence: String,
    pub sentence_sha256: String,
    pub kind: String,
    pub origin_since_ms: i64,
    pub distilled_at_ms: i64,
    pub resurfaced_count: u32,
    pub last_resurfaced_ms: Option<i64>,
    pub provenance: String,
}

/// Persisted empirical self-belief row.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSelfBeliefRow {
    pub id: String,
    pub text: String,
    pub success_evidence: u32,
    pub failure_evidence: u32,
    pub wilson_lower: f64,
    pub distinct_nights: u32,
    pub provenance: String,
    pub updated_at_ms: i64,
}

/// Persisted learned-trait proposal or approved trait row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLearnedTraitRow {
    pub id: String,
    pub text: String,
    pub evidence_nights: u32,
    pub source_dates: Vec<String>,
    pub provenance: String,
    pub status: String,
    pub added_at_ms: i64,
    pub decided_at_ms: Option<i64>,
    pub approved_by: Option<String>,
}

/// Per-user consolidation metadata & integrity alert state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredMemoryMeta {
    pub cursor_journal_date: Option<String>,
    pub evicted_total: u64,
    pub tos_provenance_blocked: u64,
    pub last_consolidation_at_ms: Option<i64>,
    pub last_diff_md: Option<String>,
    pub last_locked_core_sha256: Option<String>,
    pub integrity_alert_text: Option<String>,
    pub integrity_alert_at_ms: Option<i64>,
}

/// Full read-only snapshot for a single user.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredMemorySnapshot {
    pub short: Vec<StoredMemoryTierRow>,
    pub long: Vec<StoredMemoryTierRow>,
    pub liminal: Vec<StoredLiminalRow>,
    pub beliefs: Vec<StoredSelfBeliefRow>,
    pub traits: Vec<StoredLearnedTraitRow>,
    pub meta: StoredMemoryMeta,
}

/// Atomic commit payload for one night consolidation pass.
#[derive(Debug, Clone)]
pub struct NightConsolidationCommit {
    pub short: Vec<StoredMemoryTierRow>,
    pub long: Vec<StoredMemoryTierRow>,
    pub liminal: Vec<StoredLiminalRow>,
    pub beliefs: Vec<StoredSelfBeliefRow>,
    pub new_trait_proposal: Option<StoredLearnedTraitRow>,
    pub cursor_journal_date: Option<String>,
    pub evicted_total: u64,
    pub tos_provenance_blocked: u64,
    pub diff_md: String,
    pub locked_core_sha256: String,
    pub now_ms: i64,
}

/// Errors from atomic Memory & Identity SQLite writes.
#[derive(Debug)]
pub enum MemoryStoreError {
    LiminalImmutableViolation,
    Store(crate::Error),
}

impl From<crate::Error> for MemoryStoreError {
    fn from(e: crate::Error) -> Self {
        Self::Store(e)
    }
}

impl From<rusqlite::Error> for MemoryStoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Store(crate::Error::from(e))
    }
}

/// Single-winner CAS transition result for owner trait proposal approval / rejection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraitDecisionOutcome {
    Updated(StoredLearnedTraitRow),
    NotFound,
    AlreadyDecided(String),
    CapReached,
    LockedCoreTampered,
}

impl Store {
    /// Returns `true` if ANY Wave 4 Mechanic 4 Memory & Identity table exists in SQLite.
    /// Always `false` when `NOEVIA_MEMORY_IDENTITY_V1=0`.
    pub fn has_memory_identity_tables(&self) -> Result<bool> {
        self.with(|c| {
            for t in MEMORY_TABLES {
                if table_exists(c, t)? {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// Read-only full snapshot for `user`. Performs ZERO DDL when tables do not exist yet.
    pub fn load_memory_identity_snapshot(&self, user: &str) -> Result<StoredMemorySnapshot> {
        self.with(|c| {
            let mut snap = StoredMemorySnapshot::default();
            if table_exists(c, "agent_memory_tiers")? {
                let mut stmt = c.prepare(
                    "SELECT tier, id, text, kind, strength, recalled, distinct_recall_days,
                            recall_days_json, since_ms, last_recalled_ms, provenance
                     FROM agent_memory_tiers
                     WHERE user_id = ?1
                     ORDER BY tier ASC, strength DESC, id ASC",
                )?;
                let rows = stmt.query_map(params![user], |r| {
                    let days_json: String = r.get(7)?;
                    let recall_days: Vec<String> =
                        serde_json::from_str(&days_json).unwrap_or_default();
                    Ok(StoredMemoryTierRow {
                        tier: r.get(0)?,
                        id: r.get(1)?,
                        text: r.get(2)?,
                        kind: r.get(3)?,
                        strength: r.get(4)?,
                        recalled: u32::try_from(r.get::<_, i64>(5)?.max(0)).unwrap_or(0),
                        distinct_recall_days: u32::try_from(r.get::<_, i64>(6)?.max(0))
                            .unwrap_or(0),
                        recall_days,
                        since_ms: r.get(8)?,
                        last_recalled_ms: r.get(9)?,
                        provenance: r.get(10)?,
                    })
                })?;
                for row in rows {
                    let item = row?;
                    if item.tier == "long" {
                        snap.long.push(item);
                    } else {
                        snap.short.push(item);
                    }
                }
            }

            if table_exists(c, "agent_liminal_memories")? {
                let mut stmt = c.prepare(
                    "SELECT id, sentence, sentence_sha256, kind, origin_since_ms,
                            distilled_at_ms, resurfaced_count, last_resurfaced_ms, provenance
                     FROM agent_liminal_memories
                     WHERE user_id = ?1
                     ORDER BY distilled_at_ms DESC, id ASC",
                )?;
                let rows = stmt.query_map(params![user], |r| {
                    Ok(StoredLiminalRow {
                        id: r.get(0)?,
                        sentence: r.get(1)?,
                        sentence_sha256: r.get(2)?,
                        kind: r.get(3)?,
                        origin_since_ms: r.get(4)?,
                        distilled_at_ms: r.get(5)?,
                        resurfaced_count: u32::try_from(r.get::<_, i64>(6)?.max(0)).unwrap_or(0),
                        last_resurfaced_ms: r.get(7)?,
                        provenance: r.get(8)?,
                    })
                })?;
                for row in rows {
                    snap.liminal.push(row?);
                }
            }

            if table_exists(c, "agent_self_beliefs")? {
                let mut stmt = c.prepare(
                    "SELECT id, text, success_evidence, failure_evidence, wilson_lower,
                            distinct_nights, provenance, updated_at_ms
                     FROM agent_self_beliefs
                     WHERE user_id = ?1
                     ORDER BY wilson_lower DESC, id ASC",
                )?;
                let rows = stmt.query_map(params![user], |r| {
                    Ok(StoredSelfBeliefRow {
                        id: r.get(0)?,
                        text: r.get(1)?,
                        success_evidence: u32::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(0),
                        failure_evidence: u32::try_from(r.get::<_, i64>(3)?.max(0)).unwrap_or(0),
                        wilson_lower: r.get(4)?,
                        distinct_nights: u32::try_from(r.get::<_, i64>(5)?.max(0)).unwrap_or(0),
                        provenance: r.get(6)?,
                        updated_at_ms: r.get(7)?,
                    })
                })?;
                for row in rows {
                    snap.beliefs.push(row?);
                }
            }

            if table_exists(c, "agent_learned_traits")? {
                let mut stmt = c.prepare(
                    "SELECT id, text, evidence_nights, source_dates_json, provenance,
                            status, added_at_ms, decided_at_ms, approved_by
                     FROM agent_learned_traits
                     WHERE user_id = ?1
                     ORDER BY added_at_ms DESC, id ASC",
                )?;
                let rows = stmt.query_map(params![user], |r| {
                    let dates_json: String = r.get(3)?;
                    let source_dates: Vec<String> =
                        serde_json::from_str(&dates_json).unwrap_or_default();
                    Ok(StoredLearnedTraitRow {
                        id: r.get(0)?,
                        text: r.get(1)?,
                        evidence_nights: u32::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(0),
                        source_dates,
                        provenance: r.get(4)?,
                        status: r.get(5)?,
                        added_at_ms: r.get(6)?,
                        decided_at_ms: r.get(7)?,
                        approved_by: r.get(8)?,
                    })
                })?;
                for row in rows {
                    snap.traits.push(row?);
                }
            }

            if table_exists(c, "agent_memory_meta")? {
                if let Some(meta) = c
                    .query_row(
                        "SELECT cursor_journal_date, evicted_total, tos_provenance_blocked,
                                last_consolidation_at_ms, last_diff_md, last_locked_core_sha256,
                                integrity_alert_text, integrity_alert_at_ms
                         FROM agent_memory_meta
                         WHERE user_id = ?1",
                        params![user],
                        |r| {
                            Ok(StoredMemoryMeta {
                                cursor_journal_date: r.get(0)?,
                                evicted_total: u64::try_from(r.get::<_, i64>(1)?.max(0))
                                    .unwrap_or(0),
                                tos_provenance_blocked: u64::try_from(r.get::<_, i64>(2)?.max(0))
                                    .unwrap_or(0),
                                last_consolidation_at_ms: r.get(3)?,
                                last_diff_md: r.get(4)?,
                                last_locked_core_sha256: r.get(5)?,
                                integrity_alert_text: r.get(6)?,
                                integrity_alert_at_ms: r.get(7)?,
                            })
                        },
                    )
                    .optional()?
                {
                    snap.meta = meta;
                }
            }
            Ok(snap)
        })
    }

    /// Atomically commit one silent night consolidation pass inside ONE `IMMEDIATE` transaction.
    /// Enforces DB-level write-once immutability on `agent_liminal_memories`: any attempt to alter
    /// `sentence` or `sentence_sha256` of an existing `(user_id, id)` fails closed with
    /// `MemoryStoreError::LiminalImmutableViolation` and rolls back all writes.
    pub fn commit_night_consolidation_tx(
        &self,
        user: &str,
        commit: &NightConsolidationCommit,
    ) -> std::result::Result<(), MemoryStoreError> {
        let mut immut_violation = false;
        let res = self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_memory_identity_schema_in(&tx)?;

            // 1. Verify write-once immutability of existing Liminal sentences BEFORE any write!
            let mut existing_lim: HashMap<String, (String, String)> = HashMap::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT id, sentence, sentence_sha256
                     FROM agent_liminal_memories
                     WHERE user_id = ?1",
                )?;
                let rows = stmt.query_map(params![user], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?;
                for row in rows {
                    let (id, sent, sha) = row?;
                    existing_lim.insert(id, (sent, sha));
                }
            }
            for item in &commit.liminal {
                if let Some((old_sent, old_sha)) = existing_lim.get(&item.id) {
                    if old_sent != &item.sentence || old_sha != &item.sentence_sha256 {
                        immut_violation = true;
                        return Ok(());
                    }
                }
            }

            // 2. Replace short and long tiers for this user (bounded <= 48 each).
            tx.execute(
                "DELETE FROM agent_memory_tiers WHERE user_id = ?1",
                params![user],
            )?;
            for item in commit.short.iter().chain(commit.long.iter()) {
                let days_json =
                    serde_json::to_string(&item.recall_days).unwrap_or_else(|_| "[]".to_owned());
                tx.execute(
                    "INSERT INTO agent_memory_tiers (
                        user_id, tier, id, text, kind, strength, recalled, distinct_recall_days,
                        recall_days_json, since_ms, last_recalled_ms, provenance
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        user,
                        item.tier,
                        item.id,
                        item.text,
                        item.kind,
                        item.strength,
                        i64::from(item.recalled),
                        i64::from(item.distinct_recall_days),
                        days_json,
                        item.since_ms,
                        item.last_recalled_ms,
                        item.provenance,
                    ],
                )?;
            }

            // 3. Insert new Liminal entries write-once (NEVER UPDATE sentence/sentence_sha256!)
            //    and retire only IDs dropped due to >200 cap.
            let keep_ids: HashSet<&str> = commit.liminal.iter().map(|l| l.id.as_str()).collect();
            for old_id in existing_lim.keys() {
                if !keep_ids.contains(old_id.as_str()) {
                    tx.execute(
                        "DELETE FROM agent_liminal_memories WHERE user_id = ?1 AND id = ?2",
                        params![user, old_id],
                    )?;
                }
            }
            for item in &commit.liminal {
                if existing_lim.contains_key(&item.id) {
                    // Only resurface counters may ever advance; sentence & sentence_sha256 stay untouched.
                    tx.execute(
                        "UPDATE agent_liminal_memories
                         SET resurfaced_count = MAX(resurfaced_count, ?3),
                             last_resurfaced_ms = COALESCE(?4, last_resurfaced_ms)
                         WHERE user_id = ?1 AND id = ?2",
                        params![
                            user,
                            item.id,
                            i64::from(item.resurfaced_count),
                            item.last_resurfaced_ms,
                        ],
                    )?;
                } else {
                    tx.execute(
                        "INSERT INTO agent_liminal_memories (
                            user_id, id, sentence, sentence_sha256, kind, origin_since_ms,
                            distilled_at_ms, resurfaced_count, last_resurfaced_ms, provenance
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            user,
                            item.id,
                            item.sentence,
                            item.sentence_sha256,
                            item.kind,
                            item.origin_since_ms,
                            item.distilled_at_ms,
                            i64::from(item.resurfaced_count),
                            item.last_resurfaced_ms,
                            item.provenance,
                        ],
                    )?;
                }
            }

            // 4. Replace empirical self-beliefs for this user (bounded <= 32).
            tx.execute(
                "DELETE FROM agent_self_beliefs WHERE user_id = ?1",
                params![user],
            )?;
            for b in &commit.beliefs {
                tx.execute(
                    "INSERT INTO agent_self_beliefs (
                        user_id, id, text, success_evidence, failure_evidence,
                        wilson_lower, distinct_nights, provenance, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        user,
                        b.id,
                        b.text,
                        i64::from(b.success_evidence),
                        i64::from(b.failure_evidence),
                        b.wilson_lower,
                        i64::from(b.distinct_nights),
                        b.provenance,
                        b.updated_at_ms,
                    ],
                )?;
            }

            // MED-1: Purge any non-ToS-clean legacy rows on re-commit.
            tx.execute(
                "DELETE FROM agent_learned_traits
                 WHERE user_id = ?1 AND provenance NOT IN ('local', 'owner', 'synthetic')",
                params![user],
            )?;
            tx.execute(
                "DELETE FROM agent_liminal_memories
                 WHERE user_id = ?1 AND provenance NOT IN ('local', 'owner', 'synthetic')",
                params![user],
            )?;

            // 5. Insert AT MOST ONE new pending learned-trait proposal if absent.
            //    MED-1: Hardcode 'pending', NULL, NULL so consolidation can NEVER self-approve!
            if let Some(ref prop) = commit.new_trait_proposal {
                let dates_json =
                    serde_json::to_string(&prop.source_dates).unwrap_or_else(|_| "[]".to_owned());
                tx.execute(
                    "INSERT OR IGNORE INTO agent_learned_traits (
                        user_id, id, text, evidence_nights, source_dates_json, provenance,
                        status, added_at_ms, decided_at_ms, approved_by
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, NULL, NULL)",
                    params![
                        user,
                        prop.id,
                        prop.text,
                        i64::from(prop.evidence_nights),
                        dates_json,
                        prop.provenance,
                        prop.added_at_ms,
                    ],
                )?;
            }

            // 6. Upsert metadata (clears prior integrity alert on verified clean consolidation).
            tx.execute(
                "INSERT INTO agent_memory_meta (
                    user_id, cursor_journal_date, evicted_total, tos_provenance_blocked,
                    last_consolidation_at_ms, last_diff_md, last_locked_core_sha256,
                    integrity_alert_text, integrity_alert_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL)
                 ON CONFLICT(user_id) DO UPDATE SET
                    cursor_journal_date = excluded.cursor_journal_date,
                    evicted_total = excluded.evicted_total,
                    tos_provenance_blocked = excluded.tos_provenance_blocked,
                    last_consolidation_at_ms = excluded.last_consolidation_at_ms,
                    last_diff_md = excluded.last_diff_md,
                    last_locked_core_sha256 = excluded.last_locked_core_sha256,
                    integrity_alert_text = NULL,
                    integrity_alert_at_ms = NULL",
                params![
                    user,
                    commit.cursor_journal_date,
                    i64::try_from(commit.evicted_total).unwrap_or(i64::MAX),
                    i64::try_from(commit.tos_provenance_blocked).unwrap_or(i64::MAX),
                    commit.now_ms,
                    commit.diff_md,
                    commit.locked_core_sha256,
                ],
            )?;

            audit_memory_in(
                &tx,
                user,
                commit.now_ms,
                "memory.consolidate",
                commit.cursor_journal_date.as_deref(),
                "ok",
                None,
            )?;
            tx.commit()?;
            Ok(())
        });

        if immut_violation {
            return Err(MemoryStoreError::LiminalImmutableViolation);
        }
        res?;
        Ok(())
    }

    /// Record an urgent locked-core tamper alert for the morning brief while making ZERO writes
    /// to memory tiers, liminal entries, beliefs, or learned traits.
    pub fn record_locked_core_integrity_alert(
        &self,
        user: &str,
        alert_text: &str,
        now_ms: i64,
    ) -> Result<()> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_memory_identity_schema_in(&tx)?;
            tx.execute(
                "INSERT INTO agent_memory_meta (
                    user_id, evicted_total, tos_provenance_blocked,
                    integrity_alert_text, integrity_alert_at_ms
                 ) VALUES (?1, 0, 0, ?2, ?3)
                 ON CONFLICT(user_id) DO UPDATE SET
                    integrity_alert_text = excluded.integrity_alert_text,
                    integrity_alert_at_ms = excluded.integrity_alert_at_ms",
                params![user, alert_text, now_ms],
            )?;
            audit_memory_in(
                &tx,
                user,
                now_ms,
                "identity.locked_core_tamper",
                None,
                "refused",
                Some("locked_core_tampered"),
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Increment `resurfaced_count` & `last_resurfaced_ms` for cue-matched Liminal IDs without
    /// ever touching `sentence` or `sentence_sha256`. Performs ZERO DDL if table does not exist.
    pub fn record_liminal_resurface(
        &self,
        user: &str,
        ids: &[String],
        now_ms: i64,
    ) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.with(|conn| {
            if !table_exists(conn, "agent_liminal_memories")? {
                return Ok(0);
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut updated = 0_usize;
            for id in ids {
                updated += tx.execute(
                    "UPDATE agent_liminal_memories
                     SET resurfaced_count = resurfaced_count + 1,
                         last_resurfaced_ms = ?3
                     WHERE user_id = ?1 AND id = ?2",
                    params![user, id, now_ms],
                )?;
            }
            tx.commit()?;
            Ok(updated)
        })
    }

    /// Single-winner CAS transition (`pending -> approved | rejected`) for an owner-decided
    /// learned-trait proposal (`M4=B`), enforcing the active approved cap (`16`) atomically.
    pub fn decide_learned_trait_proposal(
        &self,
        user: &str,
        trait_id: &str,
        approve: bool,
        approved_by: &str,
        max_approved_cap: usize,
        now_ms: i64,
    ) -> Result<TraitDecisionOutcome> {
        self.with(|conn| {
            if !table_exists(conn, "agent_learned_traits")? {
                return Ok(TraitDecisionOutcome::NotFound);
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if table_exists(&tx, "agent_memory_meta")? {
                let active_alert: Option<Option<String>> = tx
                    .query_row(
                        "SELECT integrity_alert_text FROM agent_memory_meta WHERE user_id = ?1",
                        params![user],
                        |r| r.get(0),
                    )
                    .optional()?;
                if active_alert.flatten().is_some() {
                    return Ok(TraitDecisionOutcome::LockedCoreTampered);
                }
            }
            let row_opt: Option<StoredLearnedTraitRow> = tx
                .query_row(
                    "SELECT id, text, evidence_nights, source_dates_json, provenance,
                            status, added_at_ms, decided_at_ms, approved_by
                     FROM agent_learned_traits
                     WHERE user_id = ?1 AND id = ?2",
                    params![user, trait_id],
                    |r| {
                        let dates_json: String = r.get(3)?;
                        let source_dates: Vec<String> =
                            serde_json::from_str(&dates_json).unwrap_or_default();
                        Ok(StoredLearnedTraitRow {
                            id: r.get(0)?,
                            text: r.get(1)?,
                            evidence_nights: u32::try_from(r.get::<_, i64>(2)?.max(0)).unwrap_or(0),
                            source_dates,
                            provenance: r.get(4)?,
                            status: r.get(5)?,
                            added_at_ms: r.get(6)?,
                            decided_at_ms: r.get(7)?,
                            approved_by: r.get(8)?,
                        })
                    },
                )
                .optional()?;

            let Some(mut row) = row_opt else {
                return Ok(TraitDecisionOutcome::NotFound);
            };
            if row.status != "pending" {
                return Ok(TraitDecisionOutcome::AlreadyDecided(row.status));
            }
            if approve {
                let approved_count: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM agent_learned_traits
                     WHERE user_id = ?1 AND status = 'approved'",
                    params![user],
                    |r| r.get(0),
                )?;
                if usize::try_from(approved_count.max(0)).unwrap_or(usize::MAX) >= max_approved_cap
                {
                    return Ok(TraitDecisionOutcome::CapReached);
                }
            }

            let next_status = if approve { "approved" } else { "rejected" };
            let decider = if approve {
                Some(approved_by.to_owned())
            } else {
                None
            };
            let changed = tx.execute(
                "UPDATE agent_learned_traits
                 SET status = ?3, decided_at_ms = ?4, approved_by = ?5
                 WHERE user_id = ?1 AND id = ?2 AND status = 'pending'",
                params![user, trait_id, next_status, now_ms, decider],
            )?;
            if changed == 0 {
                return Ok(TraitDecisionOutcome::AlreadyDecided("decided".to_owned()));
            }
            audit_memory_in(
                &tx,
                user,
                now_ms,
                if approve {
                    "identity.trait_approve"
                } else {
                    "identity.trait_reject"
                },
                Some(trait_id),
                "ok",
                None,
            )?;
            tx.commit()?;
            row.status = next_status.to_owned();
            row.decided_at_ms = Some(now_ms);
            row.approved_by = decider;
            Ok(TraitDecisionOutcome::Updated(row))
        })
    }
}
