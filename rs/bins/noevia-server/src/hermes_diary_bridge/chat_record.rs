//! Which of Novie's chats have read the Diary: one file per account, beside the lock's own.
//!
//! - Every Diary read writes here before any of its text goes out. A read that names its chat
//!   (proof v2) marks that chat; one that does not marks every chat begun until then.
//! - Nothing ever unmarks a chat, and whatever cannot be told counts as marked.
//! - Reads this record did not see (an older version ran, a file came back from a backup) show in
//!   two ways, and each marks every chat begun until then: the lock's file, which every version
//!   writes at a read, names a later read than the record does; or the record's own file was put
//!   in place later than it says it was written.
//!
//! Nothing asks [`chats_never_read_diary`] yet.

use super::*;

const FILE: &str = "hermes-diary-chats.json";
/// Chats named one by one. Above it the oldest go into `markedUntilMs`, which marks more, not less.
pub const MAX_RECORDED_CHATS: usize = 512;
/// How far the clock that numbers her chats may be from the server's.
const CLOCK_MARGIN_MS: i64 = 5 * 60_000;
/// How long after its `writtenAtMs` a file may reach its place and still be the one written then.
const WRITE_DELAY_MS: i64 = 60_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChatReads {
    first_read_at_ms: i64,
    last_read_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChatRecord {
    version: u32,
    running_since_ms: i64,
    /// Every chat begun until then counts as marked. Never before `running_since_ms`.
    marked_until_ms: i64,
    /// The last Diary read of the account, the same as in the lock's file.
    last_read_at_ms: i64,
    written_at_ms: i64,
    /// By SHA-256 of the chat's number.
    chats: BTreeMap<String, ChatReads>,
}

impl ChatRecord {
    fn starting(at_ms: i64) -> Self {
        Self {
            version: 1,
            running_since_ms: at_ms,
            marked_until_ms: at_ms,
            last_read_at_ms: 0,
            written_at_ms: at_ms,
            chats: BTreeMap::new(),
        }
    }

    fn is_valid(&self) -> bool {
        self.version == 1
            && self.running_since_ms > 0
            && self.marked_until_ms >= self.running_since_ms
            && self.last_read_at_ms >= 0
            && self.written_at_ms > 0
            && self.chats.len() <= MAX_RECORDED_CHATS
            && self.chats.iter().all(|(hash, c)| {
                is_lower_hex_len(hash, 64)
                    && c.first_read_at_ms > 0
                    && c.last_read_at_ms >= c.first_read_at_ms
            })
    }

    fn mark_all_until(&mut self, at_ms: i64) {
        self.marked_until_ms = self.marked_until_ms.max(at_ms);
    }

    fn mark(&mut self, chat_id: &str, at_ms: i64) {
        let hash = hash_session_lineage(chat_id);
        while !self.chats.contains_key(&hash) && self.chats.len() >= MAX_RECORDED_CHATS {
            let oldest = self.chats.iter().min_by_key(|(_, c)| c.first_read_at_ms);
            let Some((key, first)) = oldest.map(|(k, c)| (k.clone(), c.first_read_at_ms)) else {
                break;
            };
            // A chat begins before its first read, so this still covers the one that goes.
            self.mark_all_until(first);
            self.chats.remove(&key);
        }
        let reads = self.chats.entry(hash).or_insert(ChatReads {
            first_read_at_ms: at_ms,
            last_read_at_ms: at_ms,
        });
        reads.last_read_at_ms = reads.last_read_at_ms.max(at_ms);
    }

    fn is_unmarked(&self, chat_id: &str, now_ms: i64) -> bool {
        !self.chats.contains_key(&hash_session_lineage(chat_id))
            && begun_at_ms(chat_id).is_some_and(|begun| {
                begun > self.marked_until_ms.saturating_add(CLOCK_MARGIN_MS)
                    && begun <= now_ms.saturating_add(CLOCK_MARGIN_MS)
            })
    }
}

/// When a chat began, from a number Hermes's API made itself: `api_<unix seconds>_<8 hex>`. No
/// other shape tells it for sure (some carry a local time without its zone, some none at all).
fn begun_at_ms(chat_id: &str) -> Option<i64> {
    let (seconds, tail) = chat_id.strip_prefix("api_")?.split_once('_')?;
    let plain = seconds.len() == 10 && seconds.bytes().all(|b| b.is_ascii_digit());
    if !plain || !is_lower_hex_len(tail, 8) {
        return None;
    }
    seconds.parse::<i64>().ok()?.checked_mul(1000)
}

/// When the file was last put in place or touched. No copy carries this time along.
#[cfg(unix)]
fn changed_at_ms(data_dir: &Path, uid: &str) -> Result<i64, ()> {
    use std::os::unix::fs::MetadataExt as _;
    let path = data_dir.join("users").join(uid).join(FILE);
    let meta = std::fs::symlink_metadata(path).map_err(|_| ())?;
    Ok(meta.ctime().saturating_mul(1000) + meta.ctime_nsec() / 1_000_000)
}

#[cfg(not(unix))]
fn changed_at_ms(_data_dir: &Path, _uid: &str) -> Result<i64, ()> {
    Err(())
}

/// The account's record with every gap in it counted as marked. `diary_read_at_ms` is the last
/// read the lock's file knows of (0: none). `Err`: broken, unreadable, or ahead of the lock's file,
/// so that one was lost and with it what it would have shown.
fn load(data_dir: &Path, uid: &str, diary_read_at_ms: i64) -> Result<Option<ChatRecord>, ()> {
    let Some(bytes) = read_user_file_sealed(data_dir, uid, FILE)? else {
        return Ok(None);
    };
    let mut record: ChatRecord =
        serde_json::from_value(parse_json_no_dup_keys(&bytes)?).map_err(|_| ())?;
    if !record.is_valid() || record.last_read_at_ms > diary_read_at_ms {
        return Err(());
    }
    if diary_read_at_ms > record.last_read_at_ms {
        record.mark_all_until(diary_read_at_ms);
    }
    let changed_at_ms = changed_at_ms(data_dir, uid)?;
    if changed_at_ms.abs_diff(record.written_at_ms) > WRITE_DELAY_MS.unsigned_abs() {
        record.mark_all_until(changed_at_ms.max(record.written_at_ms));
    }
    Ok(Some(record))
}

/// Written the way the lock's file is in the same mode.
fn store(
    data_dir: &Path,
    uid: &str,
    mode: TaintScopeMode,
    record: &mut ChatRecord,
) -> std::io::Result<()> {
    record.written_at_ms = identity::now_ms();
    let bytes = serde_json::to_vec(record)?;
    match mode {
        TaintScopeMode::Account => {
            atomic_write_0600(&data_dir.join("users").join(uid), FILE, &bytes)
        }
        TaintScopeMode::Token => atomic_write_user_file(data_dir, uid, FILE, &bytes),
    }
}

/// Records one Diary read. The lock's file knew of a read at `before_ms` and now of this one, at
/// `read_at_ms`. A record that cannot be used is begun anew: that marks every chat until now.
/// Callers hold the bridge's I/O lock and give out no text unless this succeeds.
pub(super) fn record_read(
    data_dir: &Path,
    uid: &str,
    mode: TaintScopeMode,
    chat_id: Option<&str>,
    before_ms: i64,
    read_at_ms: i64,
) -> std::io::Result<()> {
    let mut record = load(data_dir, uid, before_ms)
        .ok()
        .flatten()
        .unwrap_or_else(|| ChatRecord::starting(read_at_ms));
    match chat_id {
        Some(id) => record.mark(id, read_at_ms),
        None => record.mark_all_until(read_at_ms),
    }
    record.last_read_at_ms = read_at_ms;
    store(data_dir, uid, mode, &mut record)
}

/// Begins the record of every account that has, or had, access to the Diary and no usable record
/// yet, so that chats begun from now on can be told apart. One that cannot be begun stays missing,
/// and all its chats count as marked.
pub(crate) fn start_records(bridge: &BridgeState, data_dir: &Path) {
    let Ok(_lock) = bridge.io_lock.lock() else {
        return;
    };
    let mode = bridge.scope_mode();
    let Ok(accounts) = std::fs::read_dir(data_dir.join("users")) else {
        return;
    };
    for account in accounts.flatten() {
        let Some(uid) = account.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let has = |name: &str| std::fs::symlink_metadata(account.path().join(name)).is_ok();
        if !is_safe_dir_id(&uid) || !(has(PERSISTENT_GRANTS_FILE) || has(TAINT_FILE)) {
            continue;
        }
        let Ok(lock) = load_persisted_taint_store(data_dir, &uid, mode) else {
            continue;
        };
        let read_at_ms = lock.map_or(0, |l| l.last_read_at_ms());
        if matches!(load(data_dir, &uid, read_at_ms), Ok(Some(_))) {
            continue;
        }
        let mut record = ChatRecord::starting(identity::now_ms().max(read_at_ms));
        record.last_read_at_ms = read_at_ms;
        if store(data_dir, &uid, mode, &mut record).is_err() {
            eprintln!("noevia-server: the record of chats that read the Diary was not started");
        }
    }
}

/// Whether none of `chats` has read the Diary, as far as the server can tell for sure: `true` only
/// when each of them began while the record ran and is unmarked. A chat's parents (shortened,
/// forked, handed on) must be in the list: a number tells when its chat began, not what it was
/// given. An empty list, an unknown number and a record that cannot be read are all `false`.
/// Reads files: not for an async thread.
pub fn chats_never_read_diary(app: &App, uid: &str, chats: &[String]) -> bool {
    let Some(data_dir) = app.config.data_dir.as_deref() else {
        return false;
    };
    let bridge = &app.hermes_diary_bridge;
    let Ok(_lock) = bridge.io_lock.lock() else {
        return false;
    };
    let Ok(lock) = load_persisted_taint_store(data_dir, uid, bridge.scope_mode()) else {
        return false;
    };
    let Ok(Some(record)) = load(data_dir, uid, lock.map_or(0, |l| l.last_read_at_ms())) else {
        return false;
    };
    let now_ms = identity::now_ms();
    !chats.is_empty() && chats.iter().all(|id| record.is_unmarked(id, now_ms))
}
