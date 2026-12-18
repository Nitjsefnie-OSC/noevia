//! Wave 4 Mechanic 3: Persistent Attention Budget & Waiting Room SQLite store.
//!
//! Hard invariants:
//! - Lazy DDL only: tables `agent_waiting_room` and `agent_proactive_deliveries` are NEVER created
//!   by `Store::open` or by read-only queries (`sqlite_master` check first), guaranteeing zero DDL
//!   and zero writes while `NOEVIA_ATTENTION_WAITING_ROOM_V1` is OFF.
//! - Crash-safe atomic `IMMEDIATE` transactions for parking (with 64-item eviction), delivery
//!   recording, single-winner CAS claim (`waiting -> promoted|dismissed`), defer, and 72h fade +
//!   30-day archive prune.
//! - Strict `user_id` isolation on every query and mutation (cross-user access returns `NotFound`).
//! - Counts-only audit events (`waiting.parked`, `waiting.promoted`, `waiting.dismissed`,
//!   `waiting.deferred`, `waiting.faded`, `waiting.evicted`, `budget.throttled`): never logs text.

use crate::{new_id, Result, Store};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;

pub const MAX_WAITING_ITEMS_PER_USER: usize = 64;
pub const ARCHIVE_PRUNE_DAYS: i64 = 30;
pub const DAY_MS: i64 = 86_400_000;
pub const HOUR_MS: i64 = 3_600_000;

#[derive(Debug, Clone, PartialEq)]
pub struct WaitingRoomItem {
    pub id: String,
    pub user_id: String,
    pub channel: String,
    pub kind: String,
    pub family: String,
    pub target_id: String,
    pub signature: String,
    pub title: String,
    pub summary: String,
    pub load_weight_milli: u32,
    pub priority: u8,
    pub status: String,
    pub deferred_reason: Option<String>,
    pub source_run_id: Option<String>,
    pub approval_id: Option<String>,
    pub action_payload_json: Option<String>,
    pub created_at: i64,
    pub last_touched_at: i64,
    pub expires_at: i64,
}

pub struct NewWaitingRoomItem<'a> {
    pub user_id: &'a str,
    pub channel: &'a str,
    pub kind: &'a str,
    pub family: &'a str,
    pub target_id: &'a str,
    pub signature: &'a str,
    pub title: &'a str,
    pub summary: &'a str,
    pub load_weight_milli: u32,
    pub priority: u8,
    pub status: &'a str,
    pub deferred_reason: Option<&'a str>,
    pub source_run_id: Option<&'a str>,
    pub approval_id: Option<&'a str>,
    pub action_payload_json: Option<&'a str>,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProactiveBudgetSnapshot {
    pub used_in_last_24h: u32,
    pub last_proactive_at_ms: Option<i64>,
    pub oldest_in_last_24h_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActiveMindSummary {
    pub active_load_milli: u32,
    pub open_promises: usize,
    pub active_count: usize,
    pub waiting_count: usize,
    pub faded_total: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WaitingRoomTransition {
    Transitioned(Box<WaitingRoomItem>),
    NotFound,
    AlreadyDecided(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FadeReport {
    pub faded_count: usize,
    pub pruned_count: usize,
}

fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let found: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn ensure_waiting_room_tables(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_waiting_room (
            id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL,
            channel TEXT NOT NULL,
            kind TEXT NOT NULL,
            family TEXT NOT NULL,
            target_id TEXT NOT NULL,
            signature TEXT NOT NULL,
            title TEXT NOT NULL,
            summary TEXT NOT NULL,
            load_weight_milli INTEGER NOT NULL,
            priority INTEGER NOT NULL,
            status TEXT NOT NULL,
            deferred_reason TEXT,
            source_run_id TEXT,
            approval_id TEXT,
            action_payload_json TEXT,
            created_at INTEGER NOT NULL,
            last_touched_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_waiting_room_user_status
            ON agent_waiting_room(user_id, status, priority DESC, created_at ASC);
        CREATE INDEX IF NOT EXISTS idx_waiting_room_user_expires
            ON agent_waiting_room(user_id, status, expires_at);
        CREATE TABLE IF NOT EXISTS agent_proactive_deliveries (
            id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL,
            channel TEXT NOT NULL,
            family TEXT NOT NULL,
            signature TEXT NOT NULL,
            is_urgent INTEGER NOT NULL DEFAULT 0,
            counts_toward_budget INTEGER NOT NULL DEFAULT 1,
            delivered_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_proactive_deliveries_user_time
            ON agent_proactive_deliveries(user_id, delivered_at DESC);
        CREATE INDEX IF NOT EXISTS idx_proactive_deliveries_urgent_sig
            ON agent_proactive_deliveries(user_id, is_urgent, signature, delivered_at DESC);",
    )
}

fn write_counts_audit(
    conn: &Connection,
    user: &str,
    run_id: Option<&str>,
    action: &str,
    outcome: &str,
    code: Option<&str>,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO audit(user_id,at,run_id,actor,action,target,outcome,detail_code) \
         VALUES(?1,?2,?3,'attention_waiting_room',?4,NULL,?5,?6)",
        params![user, now, run_id, action, outcome, code],
    )?;
    Ok(())
}

fn map_waiting_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WaitingRoomItem> {
    let lw: i64 = r.get(9)?;
    let pr: i64 = r.get(10)?;
    Ok(WaitingRoomItem {
        id: r.get(0)?,
        user_id: r.get(1)?,
        channel: r.get(2)?,
        kind: r.get(3)?,
        family: r.get(4)?,
        target_id: r.get(5)?,
        signature: r.get(6)?,
        title: r.get(7)?,
        summary: r.get(8)?,
        load_weight_milli: u32::try_from(lw.max(0)).unwrap_or(400),
        priority: u8::try_from(pr.clamp(0, 255)).unwrap_or(0),
        status: r.get(11)?,
        deferred_reason: r.get(12)?,
        source_run_id: r.get(13)?,
        approval_id: r.get(14)?,
        action_payload_json: r.get(15)?,
        created_at: r.get(16)?,
        last_touched_at: r.get(17)?,
        expires_at: r.get(18)?,
    })
}

const SELECT_WAITING_COLS: &str = "id, user_id, channel, kind, family, target_id, signature, \
    title, summary, load_weight_milli, priority, status, deferred_reason, source_run_id, \
    approval_id, action_payload_json, created_at, last_touched_at, expires_at";

fn select_waiting_item(
    conn: &Connection,
    user: &str,
    id: &str,
) -> rusqlite::Result<Option<WaitingRoomItem>> {
    conn.query_row(
        &format!(
            "SELECT {SELECT_WAITING_COLS} FROM agent_waiting_room WHERE id = ?1 AND user_id = ?2"
        ),
        params![id, user],
        map_waiting_row,
    )
    .optional()
}

impl Store {
    /// Read-only check proving zero DDL occurred when `NOEVIA_ATTENTION_WAITING_ROOM_V1` is OFF.
    pub fn has_waiting_room_tables(&self) -> Result<bool> {
        self.with(|c| {
            Ok(table_exists(c, "agent_waiting_room")?
                || table_exists(c, "agent_proactive_deliveries")?)
        })
    }

    /// Read-only rolling-24h proactive interruption budget snapshot for `user`.
    /// Performs ZERO DDL if the table does not exist yet.
    pub fn proactive_budget_snapshot(
        &self,
        user: &str,
        now_ms: i64,
    ) -> Result<ProactiveBudgetSnapshot> {
        self.with(|c| {
            if !table_exists(c, "agent_proactive_deliveries")? {
                return Ok(ProactiveBudgetSnapshot::default());
            }
            let since = now_ms.saturating_sub(DAY_MS);
            let (cnt, last_at, oldest_at): (i64, Option<i64>, Option<i64>) = c.query_row(
                "SELECT COUNT(*), MAX(delivered_at), MIN(delivered_at) \
                 FROM agent_proactive_deliveries \
                 WHERE user_id = ?1 AND counts_toward_budget = 1 AND delivered_at > ?2",
                params![user, since],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            Ok(ProactiveBudgetSnapshot {
                used_in_last_24h: u32::try_from(cnt.max(0)).unwrap_or(u32::MAX),
                last_proactive_at_ms: last_at,
                oldest_in_last_24h_ms: oldest_at,
            })
        })
    }

    /// Read-only check whether an urgent integrity alert with `signature` was already sent
    /// within `[now_ms - window_secs*1000, now_ms]` (circuit-breaker against alert storms).
    pub fn urgent_signature_recently_alerted(
        &self,
        user: &str,
        signature: &str,
        window_secs: i64,
        now_ms: i64,
    ) -> Result<bool> {
        self.with(|c| {
            if signature.is_empty() || !table_exists(c, "agent_proactive_deliveries")? {
                return Ok(false);
            }
            let since = now_ms.saturating_sub(window_secs.max(0).saturating_mul(1_000));
            let cnt: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_proactive_deliveries \
                 WHERE user_id = ?1 AND is_urgent = 1 AND signature = ?2 AND delivered_at >= ?3",
                params![user, signature, since],
                |r| r.get(0),
            )?;
            Ok(cnt > 0)
        })
    }

    /// Read-only summary of `user`'s active load, open promises, waiting count, and faded total.
    /// Waiting Room items (`status = 'waiting'`) contribute `0` to `active_load_milli`.
    pub fn active_mind_summary(&self, user: &str) -> Result<ActiveMindSummary> {
        self.with(|c| {
            if !table_exists(c, "agent_waiting_room")? {
                return Ok(ActiveMindSummary::default());
            }
            let (active_load, open_promises, active_cnt): (i64, i64, i64) = c.query_row(
                "SELECT COALESCE(SUM(load_weight_milli), 0), \
                        COALESCE(SUM(CASE WHEN kind = 'promise' THEN 1 ELSE 0 END), 0), \
                        COUNT(*) \
                 FROM agent_waiting_room WHERE user_id = ?1 AND status = 'active'",
                [user],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let waiting_cnt: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_waiting_room WHERE user_id = ?1 AND status = 'waiting'",
                [user],
                |r| r.get(0),
            )?;
            let faded_cnt: i64 = c.query_row(
                "SELECT COUNT(*) FROM agent_waiting_room WHERE user_id = ?1 AND status = 'faded'",
                [user],
                |r| r.get(0),
            )?;
            Ok(ActiveMindSummary {
                active_load_milli: u32::try_from(active_load.max(0)).unwrap_or(u32::MAX),
                open_promises: usize::try_from(open_promises.max(0)).unwrap_or(0),
                active_count: usize::try_from(active_cnt.max(0)).unwrap_or(0),
                waiting_count: usize::try_from(waiting_cnt.max(0)).unwrap_or(0),
                faded_total: u64::try_from(faded_cnt.max(0)).unwrap_or(0),
            })
        })
    }

    /// Read-only list of Waiting Room items strictly owned by `user` (ordered by priority DESC, created_at ASC).
    pub fn list_waiting_room(
        &self,
        user: &str,
        status: &str,
        limit: usize,
    ) -> Result<Vec<WaitingRoomItem>> {
        self.with(|c| {
            if !table_exists(c, "agent_waiting_room")? {
                return Ok(Vec::new());
            }
            let lim = i64::try_from(limit.clamp(1, 128)).unwrap_or(64);
            let mut st = c.prepare(&format!(
                "SELECT {SELECT_WAITING_COLS} FROM agent_waiting_room \
                 WHERE user_id = ?1 AND status = ?2 \
                 ORDER BY priority DESC, created_at ASC, id ASC LIMIT ?3"
            ))?;
            let rows = st
                .query_map(params![user, status, lim], map_waiting_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Atomically park a Waiting Room item (or insert an `active` mind item) inside an `IMMEDIATE`
    /// transaction. When inserting a `waiting` item at capacity (`64` per user), evicts the
    /// lowest-priority oldest `waiting` item and records a counts-only `waiting.evicted` audit.
    pub fn insert_waiting_room_item(&self, item: &NewWaitingRoomItem<'_>) -> Result<String> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_waiting_room_tables(&tx)?;

            if item.status == "waiting" {
                let waiting_cnt: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM agent_waiting_room WHERE user_id = ?1 AND status = 'waiting'",
                    [item.user_id],
                    |r| r.get(0),
                )?;
                let cap = i64::try_from(MAX_WAITING_ITEMS_PER_USER).unwrap_or(64);
                if waiting_cnt >= cap {
                    let excess = (waiting_cnt - cap) + 1;
                    let mut st = tx.prepare(
                        "SELECT id FROM agent_waiting_room \
                         WHERE user_id = ?1 AND status = 'waiting' \
                         ORDER BY priority ASC, created_at ASC, id ASC LIMIT ?2",
                    )?;
                    let evict_ids: Vec<String> = st
                        .query_map(params![item.user_id, excess], |r| r.get(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    drop(st);
                    for eid in &evict_ids {
                        tx.execute(
                            "UPDATE agent_waiting_room SET status = 'faded', last_touched_at = ?1 \
                             WHERE id = ?2 AND user_id = ?3 AND status = 'waiting'",
                            params![item.created_at, eid, item.user_id],
                        )?;
                    }
                    if !evict_ids.is_empty() {
                        let code = format!("evicted:{}", evict_ids.len());
                        write_counts_audit(
                            &tx,
                            item.user_id,
                            item.source_run_id,
                            "waiting.evicted",
                            "ok",
                            Some(&code),
                            item.created_at,
                        )?;
                    }
                }
            }

            let id = new_id();
            tx.execute(
                "INSERT INTO agent_waiting_room \
                 (id, user_id, channel, kind, family, target_id, signature, title, summary, \
                  load_weight_milli, priority, status, deferred_reason, source_run_id, approval_id, \
                  action_payload_json, created_at, last_touched_at, expires_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![
                    id,
                    item.user_id,
                    item.channel,
                    item.kind,
                    item.family,
                    item.target_id,
                    item.signature,
                    item.title,
                    item.summary,
                    i64::from(item.load_weight_milli),
                    i64::from(item.priority),
                    item.status,
                    item.deferred_reason,
                    item.source_run_id,
                    item.approval_id,
                    item.action_payload_json,
                    item.created_at,
                    item.created_at,
                    item.expires_at,
                ],
            )?;

            if item.status == "waiting" {
                write_counts_audit(
                    &tx,
                    item.user_id,
                    item.source_run_id,
                    "waiting.parked",
                    "parked",
                    item.deferred_reason,
                    item.created_at,
                )?;
                if item.deferred_reason == Some("interruption_budget") {
                    write_counts_audit(
                        &tx,
                        item.user_id,
                        item.source_run_id,
                        "budget.throttled",
                        "throttled",
                        Some("interruption_budget"),
                        item.created_at,
                    )?;
                }
            }
            tx.commit()?;
            Ok(id)
        })
    }

    /// Atomically record a proactive delivery (for rolling 24h cap, min gap, and urgent dedup)
    /// and prune delivery rows older than 30 days.
    #[allow(clippy::too_many_arguments)]
    pub fn record_proactive_delivery(
        &self,
        user: &str,
        channel: &str,
        family: &str,
        signature: &str,
        is_urgent: bool,
        counts_toward_budget: bool,
        delivered_at: i64,
    ) -> Result<String> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_waiting_room_tables(&tx)?;
            let id = new_id();
            tx.execute(
                "INSERT INTO agent_proactive_deliveries \
                 (id, user_id, channel, family, signature, is_urgent, counts_toward_budget, delivered_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    id,
                    user,
                    channel,
                    family,
                    signature,
                    i64::from(is_urgent),
                    i64::from(counts_toward_budget),
                    delivered_at,
                ],
            )?;
            let prune_before = delivered_at.saturating_sub(ARCHIVE_PRUNE_DAYS * DAY_MS);
            tx.execute(
                "DELETE FROM agent_proactive_deliveries WHERE user_id = ?1 AND delivered_at < ?2",
                params![user, prune_before],
            )?;
            tx.commit()?;
            Ok(id)
        })
    }

    /// Atomically claim a `waiting` item owned by `user` and transition it to `to_status`
    /// (`"promoted"` or `"dismissed"`). Enforces single-winner CAS (`WHERE status = 'waiting'`)
    /// and strict user isolation (`NotFound` for another user's ID).
    pub fn transition_waiting_room_item(
        &self,
        user: &str,
        id: &str,
        to_status: &str,
        now_ms: i64,
    ) -> Result<WaitingRoomTransition> {
        self.with(|conn| {
            if !table_exists(conn, "agent_waiting_room")? {
                return Ok(WaitingRoomTransition::NotFound);
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut row) = select_waiting_item(&tx, user, id)? else {
                return Ok(WaitingRoomTransition::NotFound);
            };
            if row.status != "waiting" {
                return Ok(WaitingRoomTransition::AlreadyDecided(row.status));
            }
            let changed = tx.execute(
                "UPDATE agent_waiting_room SET status = ?1, last_touched_at = ?2 \
                 WHERE id = ?3 AND user_id = ?4 AND status = 'waiting'",
                params![to_status, now_ms, id, user],
            )?;
            if changed == 0 {
                return Ok(WaitingRoomTransition::AlreadyDecided("changed".to_owned()));
            }
            let action = match to_status {
                "promoted" => "waiting.promoted",
                "dismissed" => "waiting.dismissed",
                _ => "waiting.updated",
            };
            write_counts_audit(
                &tx,
                user,
                row.source_run_id.as_deref(),
                action,
                "ok",
                row.deferred_reason.as_deref(),
                now_ms,
            )?;
            tx.commit()?;
            row.status = to_status.to_owned();
            row.last_touched_at = now_ms;
            Ok(WaitingRoomTransition::Transitioned(Box::new(row)))
        })
    }

    /// Revert a `"promoted"` item back to `"waiting"` if downstream dispatch failed before side effects.
    pub fn revert_waiting_room_promote(&self, user: &str, id: &str, now_ms: i64) -> Result<bool> {
        self.with(|conn| {
            if !table_exists(conn, "agent_waiting_room")? {
                return Ok(false);
            }
            let changed = conn.execute(
                "UPDATE agent_waiting_room SET status = 'waiting', last_touched_at = ?1 \
                 WHERE id = ?2 AND user_id = ?3 AND status = 'promoted'",
                params![now_ms, id, user],
            )?;
            Ok(changed > 0)
        })
    }

    /// Keep a `waiting` item in the Waiting Room and refresh its fade timer (`last_touched_at = now_ms`,
    /// `expires_at = now_ms + extend_hours * 3_600_000`). Strictly user-scoped (`NotFound` for other users).
    pub fn defer_waiting_room_item(
        &self,
        user: &str,
        id: &str,
        extend_hours: u16,
        now_ms: i64,
    ) -> Result<WaitingRoomTransition> {
        self.with(|conn| {
            if !table_exists(conn, "agent_waiting_room")? {
                return Ok(WaitingRoomTransition::NotFound);
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut row) = select_waiting_item(&tx, user, id)? else {
                return Ok(WaitingRoomTransition::NotFound);
            };
            if row.status != "waiting" {
                return Ok(WaitingRoomTransition::AlreadyDecided(row.status));
            }
            let new_expires = now_ms.saturating_add(i64::from(extend_hours.max(1)) * HOUR_MS);
            tx.execute(
                "UPDATE agent_waiting_room SET last_touched_at = ?1, expires_at = ?2 \
                 WHERE id = ?3 AND user_id = ?4 AND status = 'waiting'",
                params![now_ms, new_expires, id, user],
            )?;
            write_counts_audit(
                &tx,
                user,
                row.source_run_id.as_deref(),
                "waiting.deferred",
                "ok",
                Some("extended"),
                now_ms,
            )?;
            tx.commit()?;
            row.last_touched_at = now_ms;
            row.expires_at = new_expires;
            Ok(WaitingRoomTransition::Transitioned(Box::new(row)))
        })
    }

    /// Close an `active` mind item owned by `user` so its load is released.
    pub fn close_active_mind_item(&self, user: &str, id: &str, now_ms: i64) -> Result<bool> {
        self.with(|conn| {
            if !table_exists(conn, "agent_waiting_room")? {
                return Ok(false);
            }
            let changed = conn.execute(
                "UPDATE agent_waiting_room SET status = 'dismissed', last_touched_at = ?1 \
                 WHERE id = ?2 AND user_id = ?3 AND status = 'active'",
                params![now_ms, id, user],
            )?;
            Ok(changed > 0)
        })
    }

    /// Transition untouched Waiting Room items with `expires_at <= now_ms` to `status = 'faded'`
    /// (emitting ZERO notifications) and prune archived (`faded|dismissed|promoted`) rows older
    /// than 30 days. Performs ZERO DDL if the table does not exist yet.
    pub fn fade_expired_waiting_room(
        &self,
        user_filter: Option<&str>,
        now_ms: i64,
    ) -> Result<FadeReport> {
        self.with(|conn| {
            if !table_exists(conn, "agent_waiting_room")? {
                return Ok(FadeReport::default());
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let faded_users: Vec<(String, i64)> = if let Some(u) = user_filter {
                let cnt: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM agent_waiting_room \
                     WHERE user_id = ?1 AND status = 'waiting' AND expires_at <= ?2",
                    params![u, now_ms],
                    |r| r.get(0),
                )?;
                if cnt > 0 {
                    vec![(u.to_owned(), cnt)]
                } else {
                    Vec::new()
                }
            } else {
                let mut st = tx.prepare(
                    "SELECT user_id, COUNT(*) FROM agent_waiting_room \
                     WHERE status = 'waiting' AND expires_at <= ?1 GROUP BY user_id",
                )?;
                let rows = st
                    .query_map([now_ms], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };

            let faded_count = if let Some(u) = user_filter {
                tx.execute(
                    "UPDATE agent_waiting_room SET status = 'faded', last_touched_at = ?1 \
                     WHERE user_id = ?2 AND status = 'waiting' AND expires_at <= ?1",
                    params![now_ms, u],
                )?
            } else {
                tx.execute(
                    "UPDATE agent_waiting_room SET status = 'faded', last_touched_at = ?1 \
                     WHERE status = 'waiting' AND expires_at <= ?1",
                    params![now_ms],
                )?
            };

            for (u, cnt) in &faded_users {
                let code = format!("faded:{cnt}");
                write_counts_audit(&tx, u, None, "waiting.faded", "ok", Some(&code), now_ms)?;
            }

            let prune_before = now_ms.saturating_sub(ARCHIVE_PRUNE_DAYS * DAY_MS);
            let pruned_count = if let Some(u) = user_filter {
                tx.execute(
                    "DELETE FROM agent_waiting_room \
                     WHERE user_id = ?1 AND status IN ('faded','dismissed','promoted') \
                     AND last_touched_at < ?2",
                    params![u, prune_before],
                )?
            } else {
                tx.execute(
                    "DELETE FROM agent_waiting_room \
                     WHERE status IN ('faded','dismissed','promoted') AND last_touched_at < ?1",
                    params![prune_before],
                )?
            };

            tx.commit()?;
            Ok(FadeReport {
                faded_count,
                pruned_count,
            })
        })
    }

    /// Link a real created `approval_id` / `run_id` onto a promoted Waiting Room row for traceability.
    pub fn record_waiting_room_promotion_link(
        &self,
        user: &str,
        id: &str,
        run_id: Option<&str>,
        approval_id: Option<&str>,
        meta: Option<&Value>,
    ) -> Result<()> {
        let _ = meta;
        self.with(|conn| {
            if !table_exists(conn, "agent_waiting_room")? {
                return Ok(());
            }
            conn.execute(
                "UPDATE agent_waiting_room SET source_run_id = COALESCE(?1, source_run_id), \
                 approval_id = COALESCE(?2, approval_id) \
                 WHERE id = ?3 AND user_id = ?4",
                params![run_id, approval_id, id, user],
            )?;
            Ok(())
        })
    }
}
