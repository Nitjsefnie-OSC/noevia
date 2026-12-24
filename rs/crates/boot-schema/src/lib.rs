//! cowork.db's boot schema (track R12): what core's start does to `UI_DATA_DIR/cowork.db` before it
//! serves anything, for the front to do once Node no longer starts first (the removal release calls
//! `noevia-server --ensure-schema`; nothing calls it before).
//!
//! In core's order (index.cjs): auth.cjs `createAuth` (the data directory, WAL and foreign keys, the
//! account tables and the v1/v2 migrations with v2's backfill; v3 `onboarded`; v4 `region`, `bucket`; v5
//! `insights_badge`, `insights_seen_at`; device-auth.cjs's tables and `replaced_by`;
//! `users.credential_epoch`; `passkeys.rp_id` and its backfill; the `instance_id`; the first-run setup
//! code for a database with no account; app-passwords.cjs's table), then tool-policy.cjs, dav-settings.cjs,
//! directory-mcp.cjs (with its three guarded column adds), rust-mcp-credentials.cjs, chatgpt-oauth.cjs and
//! diary-connectors.cjs. Every statement is core's own text ([`sql`]): SQLite keeps it in sqlite_master.
//! A second run changes nothing. Replayed on recorded Node boots (`tests/node_schema.rs`).
//!
//! Stricter than Node's start, which ran each statement on its own: everything after the pragmas is one
//! write transaction, so a run that fails leaves the database as it was; the first-run setup-code file
//! is written only after that commit (a run stopped before it leaves no file, and the next run makes a
//! new code), and one run at a time holds `boot-schema.lock`. A setup-code file that does not hold the
//! code of the stored hash is replaced (read bounded, never through a link, #3083). A `directory_mcp_servers`
//! with `personal` but not `declared_json` (a Node start stopped between the pair) gets the missing
//! column, where Node's start would fail on it.

pub mod sql;

use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::Path;
use zeroize::Zeroizing;

/// The deployment values core's start reads.
#[derive(Debug, Clone, Default)]
pub struct Context {
    /// `PUBLIC_ORIGIN` ('' when unset).
    pub public_origin: String,
    /// `WEBAUTHN_RP_ID` ('' when unset).
    pub rp_id: String,
}

impl Context {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        Context {
            public_origin: get("PUBLIC_ORIGIN").unwrap_or_default(),
            rp_id: get("WEBAUTHN_RP_ID").unwrap_or_default(),
        }
    }
}

/// What a boot did that its caller says aloud.
#[derive(Debug, Default)]
pub struct Booted {
    /// A new first-run setup code (core logs `FIRST-RUN SETUP CODE: <code>` and the file's path).
    pub setup_code: Option<Zeroizing<String>>,
}

#[derive(Debug)]
pub enum Error {
    /// The data directory could not be made, or the setup-code file could not be written.
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
    /// An address core's `new URL()` refuses (core's start throws then).
    Origin,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "cowork.db boot: {e}"),
            Error::Sqlite(e) => write!(f, "cowork.db boot: {e}"),
            Error::Origin => write!(f, "cowork.db boot: the public address is not a URL"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// `db.prepare('PRAGMA table_info(<table>)').all().some((c) => c.name === <column>)`.
fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool, Error> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(<v>, unixepoch() * 1000)`.
fn version(db: &Connection, v: i64) -> Result<(), Error> {
    db.execute(
        &format!(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES({v}, unixepoch() * 1000)"
        ),
        [],
    )?;
    Ok(())
}

/// auth.cjs `setting(key)`: the value, `None` for no row; `||` also skips ''.
fn setting(db: &Connection, key: &str) -> Result<Option<String>, Error> {
    Ok(db
        .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .filter(|v| !v.is_empty()))
}

/// auth.cjs `rpFor(origin)`: the address's host name, or `rpId` while the host is it or below it.
fn rp_for(origin: &str, rp_id: &str) -> Result<String, Error> {
    let host = if origin.is_empty() {
        "localhost".to_string()
    } else {
        url::Url::parse(origin)
            .map_err(|_| Error::Origin)?
            .host_str()
            .unwrap_or("")
            .to_string()
    };
    if !rp_id.is_empty() && (host == rp_id || host.ends_with(&format!(".{rp_id}"))) {
        Ok(rp_id.to_string())
    } else {
        Ok(host)
    }
}

/// `crypto.randomUUID()` from 16 random bytes.
fn uuid_v4(bytes: [u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (i, b) in bytes.iter().enumerate() {
        let b = match i {
            6 => (b & 0x0f) | 0x40,
            8 => (b & 0x3f) | 0x80,
            _ => *b,
        };
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// `Buffer#toString('base64url')`.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            let index = ((n >> (18 - 6 * i)) & 63) as usize;
            if let Some(c) = ALPHABET.get(index) {
                out.push(char::from(*c));
            }
        }
    }
    out
}

/// Every table the boot leaves in cowork.db (`tests/node_schema.rs` checks this list against what
/// [`ensure`] makes).
pub const TABLES: &[&str] = &[
    "schema_migrations",
    "settings",
    "users",
    "sessions",
    "passkeys",
    "challenges",
    "invitations",
    "recoveries",
    "audit_events",
    "storage_connections",
    "user_appearance",
    "user_features",
    "device_authorizations",
    "device_grants",
    "device_tokens",
    "app_passwords",
    "tool_policies",
    "dav_settings",
    "directory_mcp_servers",
    "mcp_oauth_clients",
    "mcp_oauth_tokens",
    "directory_mcp_user_keys",
    "chatgpt_oauth_tokens",
    "diary_connectors",
];

/// Whether `data_dir/cowork.db` holds a finished boot: every table in [`TABLES`], migration 5 and the
/// `instance_id` setting. [`ensure`] commits all of these in one transaction, so a database that has
/// them all is one a whole run left. Opened read-only: nothing is created or changed. A front started
/// without Node answers `/api/ready` from this (core's `processReady` meant its start-up, these steps
/// included, had run).
pub fn is_booted(data_dir: &Path) -> Result<bool, Error> {
    let path = data_dir.join("cowork.db");
    if !path.is_file() {
        return Ok(false);
    }
    match booted_in(&path, false) {
        // A WAL database closed cleanly has no -wal or -shm; a read-only open must then make the
        // -shm and fails where it cannot (a read-only folder or mount): "attempt to write a readonly
        // database", a false 503. With no -wal there is no writer (one holds its -wal open) and
        // nothing past the main file, so an immutable read is the same answer.
        // noevia#3202: only for such an error (read-only, permission, cannot open), never for any
        // other (a corrupt file, a busy database: those stay errors), and only when nothing but the
        // main file holds the database ([`immutable_is_whole`]: its own journal mode, WAL or not).
        Err(e) if read_only_error(&e) && immutable_is_whole(data_dir) => booted_in(&path, true),
        other => other,
    }
}

/// noevia#3202: whether `e` is what a read-only open gives in a folder, mount or file it cannot write
/// (SQLite's read-only, permission or cannot-open codes): the one case an immutable read may answer.
fn read_only_error(e: &Error) -> bool {
    matches!(
        e,
        Error::Sqlite(rusqlite::Error::SqliteFailure(f, _)) if matches!(
            f.code,
            rusqlite::ErrorCode::ReadOnly
                | rusqlite::ErrorCode::PermissionDenied
                | rusqlite::ErrorCode::CannotOpen
        )
    )
}

/// cowork.db's journal, read from its header: bytes 18 and 19 (the file format's write and read
/// versions) are 1 for a rollback journal (DELETE, TRUNCATE, PERSIST, MEMORY, OFF) and 2 for WAL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Journal {
    Rollback,
    Wal,
}

/// The journal `path`'s header names, `None` for a file that is not an SQLite database (or shorter
/// than its header). A plain read of the file: nothing is created.
fn journal_of(path: &Path) -> Option<Journal> {
    use std::io::Read;
    let mut head = [0u8; 100];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head.get(..16)? != b"SQLite format 3\0" {
        return None;
    }
    match (head.get(18)?, head.get(19)?) {
        (1, 1) => Some(Journal::Rollback),
        (2, 2) => Some(Journal::Wal),
        _ => None,
    }
}

/// noevia#3202: whether an immutable read of `data_dir/cowork.db` (SQLite then reads no journal and
/// takes no lock) sees the whole database: a WAL database with no `-wal` (no writer, nothing past
/// the main file), or a rollback-journal one with no `-journal` (no hot journal to roll back). Not
/// for a file whose header is not SQLite's.
fn immutable_is_whole(data_dir: &Path) -> bool {
    let other = match journal_of(&data_dir.join("cowork.db")) {
        Some(Journal::Wal) => "cowork.db-wal",
        Some(Journal::Rollback) => "cowork.db-journal",
        None => return false,
    };
    !data_dir.join(other).exists()
}

fn booted_in(path: &Path, immutable: bool) -> Result<bool, Error> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = if immutable {
        let mut uri = url::Url::from_file_path(std::path::absolute(path)?)
            .map_err(|()| Error::Io(std::io::Error::other("cowork.db's path is not a file URL")))?;
        uri.set_query(Some("immutable=1"));
        Connection::open_with_flags(uri.as_str(), flags | rusqlite::OpenFlags::SQLITE_OPEN_URI)?
    } else {
        Connection::open_with_flags(path, flags)?
    };
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    for table in TABLES {
        let n: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?",
            [table],
            |r| r.get(0),
        )?;
        if n != 1 {
            return Ok(false);
        }
    }
    let v5: i64 = db.query_row(
        "SELECT count(*) FROM schema_migrations WHERE version=5",
        [],
        |r| r.get(0),
    )?;
    Ok(v5 == 1 && setting(&db, "instance_id")?.is_some())
}

/// The whole boot, in core's order. `random` fills buffers from the caller's CSPRNG.
pub fn ensure(
    data_dir: &Path,
    ctx: &Context,
    random: &mut dyn FnMut(&mut [u8]),
) -> Result<Booted, Error> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data_dir)?;
    // One boot at a time per data directory (two supervisors, or a restart racing a slow run): the
    // lock is held over the whole run, the setup-code file included, and released when `_lock` drops
    // (or the process dies). The file is never removed, so every run locks the same inode.
    let _lock = {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(data_dir.join(LOCK_FILE))?;
        file.lock()?;
        file
    };
    let mut conn = Connection::open(data_dir.join("cowork.db"))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // Every step below in one write transaction: a run that fails anywhere leaves the database as it
    // was (SQLite's DDL is transactional; the statements' text, and so sqlite_master, is the same), so
    // no column pair is ever half added and the next run starts again from the same place.
    let db = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let setup_file = data_dir.join("first-run-setup-code");
    let booted = steps(&db, ctx, random, &setup_file)?;
    db.commit()?;
    // After the commit: the hash is saved, so the file's code is usable the moment it appears. A run
    // that fails here leaves a hash and no file; the next run (no account, no file) makes a new pair.
    if let Some(code) = &booted.setup_code {
        write_setup_file(data_dir, &setup_file, code)?;
    }
    Ok(booted)
}

/// The lock file [`ensure`] holds (in the data directory, never removed).
pub const LOCK_FILE: &str = "boot-schema.lock";

/// `first-run-setup-code`, whole or not at all: written to a temporary name, synced, then linked to
/// its name (a link never replaces an existing path, core's flag 'wx'), then the directory synced.
fn write_setup_file(data_dir: &Path, setup_file: &Path, code: &str) -> Result<(), Error> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = data_dir.join("first-run-setup-code.tmp");
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(format!("{code}\n").as_bytes())?;
        file.sync_all()?;
        std::fs::hard_link(&tmp, setup_file)
    })();
    let _ = std::fs::remove_file(&tmp);
    written?;
    std::fs::File::open(data_dir)?.sync_all()?;
    Ok(())
}

/// The length of a setup code [`steps`] makes: base64url of 16 random bytes (core's
/// `randomBytes(16).toString('base64url')`).
const SETUP_CODE_LEN: usize = 22;
/// The longest accepted file: the code and its newline.
const SETUP_FILE_MAX: usize = SETUP_CODE_LEN + 1;

/// `O_NOFOLLOW | O_NONBLOCK` for the targets whose values are known (a link is refused by the open
/// itself, and a FIFO never blocks it); 0 elsewhere, where the handle checks below still apply.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "riscv64")
))]
const NOFOLLOW_NONBLOCK: i32 = 0o400000 | 0o4000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const NOFOLLOW_NONBLOCK: i32 = 0o100000 | 0o4000;
#[cfg(target_os = "macos")]
const NOFOLLOW_NONBLOCK: i32 = 0x100 | 0x4;
#[cfg(not(any(
    all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "riscv64",
            target_arch = "aarch64"
        )
    ),
    target_os = "macos"
)))]
const NOFOLLOW_NONBLOCK: i32 = 0;

/// Whether `setup_file` is a regular file that does not hold the code `hash` is for (#3083). The file
/// is opened once without following a link, its type is checked on the open handle (and the handle
/// must be the entry the path names, so a link swapped in is never followed), and at most
/// [`SETUP_FILE_MAX`] + 1 bytes are read: more than that is excess data, so a mismatch. A missing
/// entry, or one that is not a regular file, is not a mismatch (it is left as it is).
fn setup_file_mismatches(setup_file: &Path, hash: &str) -> Result<bool, Error> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let entry = match std::fs::symlink_metadata(setup_file) {
        Ok(m) if m.file_type().is_file() => m,
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW_NONBLOCK)
        .open(setup_file)
    {
        Ok(file) => file,
        // Gone, or swapped for a link (ELOOP) since the look: not a regular file now.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) if e.raw_os_error() == Some(LOOP_ERRNO) => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let held = file.metadata()?;
    if !held.file_type().is_file() || held.dev() != entry.dev() || held.ino() != entry.ino() {
        return Ok(false);
    }
    // A fixed buffer, so the code is never copied into memory that is not wiped.
    let mut buf = Zeroizing::new([0u8; SETUP_FILE_MAX + 1]);
    let mut len = 0;
    while let Some(rest) = buf.get_mut(len..).filter(|rest| !rest.is_empty()) {
        match file.read(rest) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    if len > SETUP_FILE_MAX {
        return Ok(true);
    }
    let text = buf.get(..len).unwrap_or_default();
    let code = text.strip_suffix(b"\n").unwrap_or(text);
    Ok(format!("{:x}", Sha256::digest(code)) != hash)
}

/// `ELOOP`: what an `O_NOFOLLOW` open of a link fails with.
#[cfg(target_os = "linux")]
const LOOP_ERRNO: i32 = 40;
#[cfg(not(target_os = "linux"))]
const LOOP_ERRNO: i32 = 62;

/// The steps inside [`ensure`]'s transaction.
fn steps(
    db: &Connection,
    ctx: &Context,
    random: &mut dyn FnMut(&mut [u8]),
    setup_file: &Path,
) -> Result<Booted, Error> {
    db.execute_batch(sql::AUTH)?;
    // v3
    if !has_column(db, "user_features", "onboarded")? {
        db.execute_batch(sql::V3)?;
    }
    version(db, 3)?;
    // v4
    if !has_column(db, "storage_connections", "region")? {
        db.execute_batch(
            "ALTER TABLE storage_connections ADD COLUMN region TEXT NOT NULL DEFAULT 'us-east-1'",
        )?;
    }
    if !has_column(db, "storage_connections", "bucket")? {
        db.execute_batch(
            "ALTER TABLE storage_connections ADD COLUMN bucket TEXT NOT NULL DEFAULT ''",
        )?;
    }
    version(db, 4)?;
    // v5
    if !has_column(db, "user_features", "insights_badge")? {
        db.execute_batch(
            "ALTER TABLE user_features ADD COLUMN insights_badge INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    if !has_column(db, "user_features", "insights_seen_at")? {
        db.execute_batch("ALTER TABLE user_features ADD COLUMN insights_seen_at INTEGER")?;
    }
    version(db, 5)?;
    // device-auth.cjs ensureDeviceSchema
    db.execute_batch(sql::DEVICE)?;
    if !has_column(db, "device_tokens", "replaced_by")? {
        db.execute_batch("ALTER TABLE device_tokens ADD COLUMN replaced_by TEXT")?;
    }
    if !has_column(db, "users", "credential_epoch")? {
        db.execute_batch(
            "ALTER TABLE users ADD COLUMN credential_epoch INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    // The relying party a passkey made before rp_id was recorded belongs to.
    let origin = setting(db, "public_origin_admin")?
        .or_else(|| Some(ctx.public_origin.clone()).filter(|o| !o.is_empty()))
        .map_or_else(|| setting(db, "public_origin"), |o| Ok(Some(o)))?
        .unwrap_or_default();
    let relying_party = rp_for(&origin, &ctx.rp_id)?;
    if !has_column(db, "passkeys", "rp_id")? {
        db.execute_batch("ALTER TABLE passkeys ADD COLUMN rp_id TEXT")?;
    }
    // noevia#4561: the browser line a passkey was made with. Optional: an older version names its columns
    // and never sees it.
    if !has_column(db, "passkeys", "made_with")? {
        db.execute_batch("ALTER TABLE passkeys ADD COLUMN made_with TEXT")?;
    }
    let backfill = setting(db, "passkey_rp_id")?.unwrap_or(relying_party);
    db.execute(
        "UPDATE passkeys SET rp_id=? WHERE rp_id IS NULL",
        [backfill],
    )?;
    db.execute("DELETE FROM settings WHERE key='passkey_rp_id'", [])?;
    if setting(db, "instance_id")?.is_none() {
        let mut b = [0u8; 16];
        random(&mut b);
        db.execute(
            "INSERT OR IGNORE INTO settings(key,value) VALUES('instance_id',?)",
            [uuid_v4(b)],
        )?;
    }
    // The first-run setup code, for a database with no account yet.
    let mut booted = Booted::default();
    let users: i64 = db.query_row("SELECT count(*) AS n FROM users", [], |r| r.get(0))?;
    // A regular file is kept only while it holds the code the stored hash is for (with or without its
    // newline); anything else (empty, cut short, oversized, another code) is replaced by a new code.
    // With no stored hash the file is kept as core's start keeps it (flag 'wx'). The check reads at
    // most one byte past the longest accepted form, so a damaged or huge file costs nothing (#3083).
    if users == 0 {
        if let Some(hash) = setting(db, "setup_code_hash")? {
            if setup_file_mismatches(setup_file, &hash)? {
                std::fs::remove_file(setup_file)?;
            }
        }
    }
    if users == 0 && !setup_file.exists() {
        let mut b = Zeroizing::new([0u8; 16]);
        random(b.as_mut_slice());
        let code = Zeroizing::new(base64url(b.as_slice()));
        // The file is written by [`ensure`] after the commit (write_setup_file), never before: a run
        // stopped between the two leaves no file, so the next run makes a new code and hash.
        db.execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('setup_code_hash',?)",
            [format!("{:x}", Sha256::digest(code.as_bytes()))],
        )?;
        booted.setup_code = Some(code);
    }
    db.execute_batch(sql::APP_PASSWORDS)?;
    db.execute_batch(sql::TOOL_POLICIES)?;
    db.execute_batch(sql::DAV_SETTINGS)?;
    db.execute_batch(sql::DIRECTORY_MCP)?;
    let directory_column = |name: &str| -> Result<bool, Error> {
        Ok(db
            .query_row(
                "SELECT 1 FROM pragma_table_info('directory_mcp_servers') WHERE name=?",
                [name],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    if !directory_column("headers_enc")? {
        db.execute_batch("ALTER TABLE directory_mcp_servers ADD COLUMN headers_enc TEXT")?;
    }
    if !directory_column("oauth")? {
        db.execute_batch(
            "ALTER TABLE directory_mcp_servers ADD COLUMN oauth INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    if !directory_column("personal")? {
        db.execute_batch("ALTER TABLE directory_mcp_servers ADD COLUMN personal INTEGER NOT NULL DEFAULT 0; ALTER TABLE directory_mcp_servers ADD COLUMN declared_json TEXT NOT NULL DEFAULT '[]'")?;
    } else if !directory_column("declared_json")? {
        // The pair's second half, missing after a start that stopped between the two (Node's start
        // then fails on every read of the table): added with the same statement, so the same text.
        db.execute_batch(
            "ALTER TABLE directory_mcp_servers ADD COLUMN declared_json TEXT NOT NULL DEFAULT '[]'",
        )?;
    }
    db.execute_batch(sql::MCP_CREDENTIALS)?;
    db.execute_batch(sql::CHATGPT_OAUTH)?;
    db.execute_batch(sql::DIARY_CONNECTORS)?;
    Ok(booted)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sqlite_error(code: i32) -> Error {
        Error::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ))
    }

    fn booted(dir: &Path) {
        ensure(dir, &Context::default(), &mut |b| b.fill(5)).unwrap();
    }

    fn stored_hash(dir: &Path) -> String {
        Connection::open(dir.join("cowork.db"))
            .unwrap()
            .query_row(
                "SELECT value FROM settings WHERE key='setup_code_hash'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The file and the stored hash are one pair: the file holds the code (and its newline) whose hash
    /// is stored.
    fn assert_pair(dir: &Path, code: &str) {
        assert_eq!(code.len(), SETUP_CODE_LEN);
        assert_eq!(
            std::fs::read_to_string(dir.join("first-run-setup-code")).unwrap(),
            format!("{code}\n")
        );
        assert_eq!(
            stored_hash(dir),
            format!("{:x}", Sha256::digest(code.as_bytes()))
        );
    }

    /// #3083: a valid code is kept with and without its newline; a mismatched, short, empty or
    /// oversized file is replaced by a new pair.
    #[test]
    fn a_setup_file_is_kept_only_while_it_holds_the_stored_code() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut n = 0u8;
        let mut random = |b: &mut [u8]| {
            for x in b.iter_mut() {
                n = n.wrapping_add(11);
                *x = n;
            }
        };
        let file = dir.join("first-run-setup-code");
        let first = ensure(dir, &Context::default(), &mut random).unwrap();
        let code = first.setup_code.unwrap().to_string();
        assert_pair(dir, &code);
        // Both accepted forms are kept untouched.
        assert!(ensure(dir, &Context::default(), &mut random)
            .unwrap()
            .setup_code
            .is_none());
        assert_pair(dir, &code);
        std::fs::write(&file, &code).unwrap();
        assert!(ensure(dir, &Context::default(), &mut random)
            .unwrap()
            .setup_code
            .is_none());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), code);
        // Anything else is replaced, and the new file and hash are a pair.
        let mut last = code.clone();
        for bad in [
            String::new(),
            "\n".to_owned(),
            code[..10].to_owned(),
            format!("{code}\n\n"),
            format!("{code}x"),
            "A".repeat(SETUP_CODE_LEN),
        ] {
            std::fs::remove_file(&file).unwrap();
            std::fs::write(&file, &bad).unwrap();
            let next = ensure(dir, &Context::default(), &mut random)
                .unwrap()
                .setup_code;
            assert!(next.is_some(), "{bad:?} was kept");
            let next = next.unwrap().to_string();
            assert_ne!(next, last);
            assert_pair(dir, &next);
            last = next;
        }
    }

    /// #3083: a huge (sparse, 16 GiB) file that starts with the valid code is processed by reading at
    /// most one byte past the accepted length, and replaced by a consistent new pair.
    #[test]
    fn an_oversized_setup_file_is_read_bounded_and_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let file = dir.join("first-run-setup-code");
        let mut fill = 1u8;
        let code = ensure(dir, &Context::default(), &mut |b| {
            fill = fill.wrapping_add(1);
            b.fill(fill)
        })
        .unwrap()
        .setup_code
        .unwrap()
        .to_string();
        let f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        f.set_len(16 * 1024 * 1024 * 1024).unwrap();
        drop(f);
        assert!(setup_file_mismatches(&file, &stored_hash(dir)).unwrap());
        let started = std::time::Instant::now();
        let next = ensure(dir, &Context::default(), &mut |b| b.fill(99))
            .unwrap()
            .setup_code
            .unwrap()
            .to_string();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_ne!(next, code);
        assert_pair(dir, &next);
        assert_eq!(
            std::fs::metadata(&file).unwrap().len(),
            SETUP_FILE_MAX as u64
        );
    }

    /// #3083: a link at the file's name is never followed, read or removed through: its target, a
    /// file with another code, is left as it is.
    #[test]
    fn a_linked_setup_file_is_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("ui-data");
        std::fs::create_dir(&dir).unwrap();
        booted(&dir);
        let file = dir.join("first-run-setup-code");
        let elsewhere = temp.path().join("elsewhere");
        std::fs::write(&elsewhere, "not-the-code\n").unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        assert!(!setup_file_mismatches(&file, &stored_hash(&dir)).unwrap());
        booted(&dir);
        assert!(std::fs::symlink_metadata(&file)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_to_string(&elsewhere).unwrap(),
            "not-the-code\n"
        );
        // A FIFO is not opened for a blocking read either.
        std::fs::remove_file(&file).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(&file)
            .status()
            .is_ok_and(|s| s.success());
        if made {
            assert!(!setup_file_mismatches(&file, &stored_hash(&dir)).unwrap());
        }
        assert!(!setup_file_mismatches(&dir.join("absent"), "x").unwrap());
    }

    /// Whether this process writes through a 0555 folder (root does): the read-only cases then cannot fail.
    fn writes_through_read_only(dir: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let probe = dir.join("probe");
        std::fs::create_dir(&probe).unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).unwrap();
        let root = std::fs::write(probe.join("x"), b"").is_ok();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
        root
    }

    fn read_only(dir: &Path, on: bool) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            dir,
            std::fs::Permissions::from_mode(if on { 0o555 } else { 0o700 }),
        )
        .unwrap();
    }

    #[test]
    fn only_a_read_only_open_error_may_be_retried() {
        for code in [
            rusqlite::ffi::SQLITE_READONLY,
            rusqlite::ffi::SQLITE_READONLY_CANTINIT,
            rusqlite::ffi::SQLITE_READONLY_RECOVERY,
            rusqlite::ffi::SQLITE_READONLY_DIRECTORY,
            rusqlite::ffi::SQLITE_PERM,
            rusqlite::ffi::SQLITE_CANTOPEN,
        ] {
            assert!(read_only_error(&sqlite_error(code)), "{code}");
        }
        for code in [
            rusqlite::ffi::SQLITE_NOTADB,
            rusqlite::ffi::SQLITE_CORRUPT,
            rusqlite::ffi::SQLITE_BUSY,
            rusqlite::ffi::SQLITE_LOCKED,
            rusqlite::ffi::SQLITE_IOERR,
            rusqlite::ffi::SQLITE_FULL,
            rusqlite::ffi::SQLITE_ERROR,
        ] {
            assert!(!read_only_error(&sqlite_error(code)), "{code}");
        }
        assert!(!read_only_error(&Error::Io(std::io::Error::other("qa"))));
        assert!(!read_only_error(&Error::Origin));
        assert!(!read_only_error(&Error::Sqlite(
            rusqlite::Error::QueryReturnedNoRows
        )));
    }

    /// noevia#3202: an error that is not a read-only one is answered as the error (a false 503 is not
    /// made a 200 by an immutable read): a file that is not a database, in a folder with no -wal.
    #[test]
    fn a_non_read_only_error_is_not_retried() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("cowork.db"), vec![7u8; 4096]).unwrap();
        assert_eq!(journal_of(&temp.path().join("cowork.db")), None);
        assert!(!immutable_is_whole(temp.path()));
        let answer = is_booted(temp.path());
        assert!(
            matches!(&answer, Err(e) if !read_only_error(e)),
            "{answer:?}"
        );
    }

    #[test]
    fn the_journal_is_read_from_the_header_wal_or_not() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("wal");
        booted(&dir);
        assert_eq!(journal_of(&dir.join("cowork.db")), Some(Journal::Wal));
        assert!(immutable_is_whole(&dir));
        std::fs::write(dir.join("cowork.db-wal"), b"").unwrap();
        assert!(!immutable_is_whole(&dir), "a -wal: a writer may hold pages");
        std::fs::remove_file(dir.join("cowork.db-wal")).unwrap();
        // The same database in rollback-journal mode (DELETE): its header says so.
        let db = Connection::open(dir.join("cowork.db")).unwrap();
        let mode: String = db
            .query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        drop(db);
        assert_eq!(journal_of(&dir.join("cowork.db")), Some(Journal::Rollback));
        assert!(!dir.join("cowork.db-wal").exists());
        assert!(immutable_is_whole(&dir));
        assert!(is_booted(&dir).unwrap(), "a booted DELETE-mode database");
        std::fs::write(dir.join("cowork.db-journal"), b"qa hot journal").unwrap();
        assert!(
            !immutable_is_whole(&dir),
            "a hot journal: an immutable read would skip its rollback"
        );
        assert_eq!(journal_of(&temp.path().join("absent.db")), None);
    }

    /// noevia#3202: the immutable retry in a read-only folder, for a WAL database and for a DELETE-mode
    /// one; the error it is retried on is a read-only one. Skipped as root (root writes through 0555).
    #[test]
    fn a_read_only_folder_is_read_for_wal_and_rollback_databases() {
        let temp = tempfile::tempdir().unwrap();
        if writes_through_read_only(temp.path()) {
            eprintln!("skip: running as root, 0555 does not stop writes");
            return;
        }
        for delete in [false, true] {
            let dir = temp.path().join(if delete { "delete" } else { "wal" });
            booted(&dir);
            if delete {
                let db = Connection::open(dir.join("cowork.db")).unwrap();
                db.pragma_update(None, "journal_mode", "DELETE").unwrap();
            }
            for f in ["cowork.db-wal", "cowork.db-shm"] {
                let _ = std::fs::remove_file(dir.join(f));
            }
            read_only(&dir, true);
            let plain = booted_in(&dir.join("cowork.db"), false);
            if let Err(e) = &plain {
                assert!(read_only_error(e), "retried on: {e}");
            }
            assert!(is_booted(&dir).unwrap(), "delete={delete}");
            read_only(&dir, false);
        }
        // A WAL database whose -wal is there (a writer's pages may be in it): never read immutable.
        let dir = temp.path().join("wal");
        std::fs::write(dir.join("cowork.db-wal"), b"").unwrap();
        assert!(!immutable_is_whole(&dir));
    }

    #[test]
    fn identifiers_have_node_shapes() {
        assert_eq!(base64url(&[0xfb; 16]), "-_v7-_v7-_v7-_v7-_v7-w");
        assert_eq!(base64url(&[0u8; 16]).len(), 22);
        let id = uuid_v4([0xff; 16]);
        assert_eq!(id, "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert_eq!(rp_for("", "").unwrap(), "localhost");
        assert_eq!(rp_for("https://app.qa.test", "qa.test").unwrap(), "qa.test");
        assert_eq!(
            rp_for("https://app.qa.test", "other.test").unwrap(),
            "app.qa.test"
        );
        assert_eq!(rp_for("http://[::1]:3000", "").unwrap(), "[::1]");
        assert!(rp_for("not a url", "").is_err());
    }
}
