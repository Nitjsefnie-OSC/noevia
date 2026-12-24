#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! cowork.db's boot replayed on recorded Node boots (`fixtures/node-boot-schema.v1.json`, written by
//! `record_schema.cjs` from core's own start-up modules): from the same starting database, files and
//! environment, sqlite_master, the journal mode, the migrations, the settings, the backfilled rows and
//! the first-run setup code come out as Node left them, and a second run changes nothing.
use boot_schema::{ensure, Context};
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const FIXTURE: &str = include_str!("fixtures/node-boot-schema.v1.json");

fn value(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
        ValueRef::Blob(b) => json!(b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
    }
}

fn rows(db: &Connection, sql: &str) -> Vec<Value> {
    let mut stmt = db.prepare(sql).unwrap();
    let names: Vec<String> = stmt
        .column_names()
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut out = Vec::new();
    let mut q = stmt.query([]).unwrap();
    while let Some(row) = q.next().unwrap() {
        let mut m = Map::new();
        for (i, n) in names.iter().enumerate() {
            m.insert(n.clone(), value(row.get_ref(i).unwrap()));
        }
        out.push(Value::Object(m));
    }
    out
}

fn dump(dir: &Path) -> Value {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let journal: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let versions: Vec<Value> = rows(
        &db,
        "SELECT version FROM schema_migrations ORDER BY version",
    )
    .into_iter()
    .map(|r| r["version"].clone())
    .collect();
    let settings: Vec<Value> = rows(&db, "SELECT key, value FROM settings ORDER BY key")
        .into_iter()
        .map(|r| {
            let (k, v) = (
                r["key"].as_str().unwrap().to_string(),
                r["value"].as_str().unwrap().to_string(),
            );
            let uuid = v.len() == 36 && v.as_bytes()[14] == b'4' && v.split('-').count() == 5;
            if k == "instance_id" && uuid {
                json!([k, "<uuid>"])
            } else if k == "setup_code_hash" && v.len() == 64 {
                json!([k, "<sha256>"])
            } else {
                json!([k, v])
            }
        })
        .collect();
    let features: Vec<Value> = rows(&db, "SELECT * FROM user_features ORDER BY user_id")
        .into_iter()
        .map(|mut r| {
            if r["updated_at"]
                .as_i64()
                .is_some_and(|t| t > 1_000_000_000_000)
            {
                r["updated_at"] = json!("<now>");
            }
            r
        })
        .collect();
    let hash: Option<String> = db
        .query_row(
            "SELECT value FROM settings WHERE key='setup_code_hash'",
            [],
            |r| r.get(0),
        )
        .ok();
    let file = dir.join("first-run-setup-code");
    let setup = std::fs::read_to_string(&file).ok().map(|text| {
        let code = text.strip_suffix('\n').unwrap_or(&text).to_string();
        let shape = if text.len() == 23
            && text.ends_with('\n')
            && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            "base64url-16-bytes"
        } else if text == "qa-kept\n" {
            "kept"
        } else {
            "other"
        };
        json!({
            "shape": shape,
            "mode": format!("{:o}", std::fs::metadata(&file).unwrap().permissions().mode() & 0o777),
            "hashMatches": hash.as_deref() == Some(format!("{:x}", Sha256::digest(code.as_bytes())).as_str()),
        })
    });
    json!({
        "master": rows(&db, "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name"),
        "journal": journal,
        "versions": versions,
        "settings": settings,
        "features": features,
        "passkeys": rows(&db, "SELECT id, rp_id FROM passkeys ORDER BY id"),
        "storage": rows(&db, "SELECT * FROM storage_connections ORDER BY user_id"),
        "directory": rows(&db, "SELECT * FROM directory_mcp_servers ORDER BY id"),
        "setupFile": setup.unwrap_or(Value::Null),
    })
}

#[test]
fn recorded_node_boots() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 15, "corpus shrank to {}", cases.len());
    for case in cases {
        let name = case["name"].as_str().unwrap();
        assert_eq!(
            case["idempotent"], true,
            "{name}: Node's second start changed something"
        );
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("ui-data");
        std::fs::create_dir(&dir).unwrap();
        if let Some(seed) = case["seed"].as_str() {
            Connection::open(dir.join("cowork.db"))
                .unwrap()
                .execute_batch(seed)
                .unwrap();
        }
        if case["keepSetupFile"] == true {
            std::fs::write(dir.join("first-run-setup-code"), "qa-kept\n").unwrap();
            std::fs::set_permissions(
                dir.join("first-run-setup-code"),
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        let env = case["env"].clone();
        let ctx = Context::from_lookup(|k| env[k].as_str().map(str::to_owned));
        let mut n = 0u8;
        let mut random = |buf: &mut [u8]| {
            for b in buf.iter_mut() {
                n = n.wrapping_add(37);
                *b = n;
            }
        };
        let first = ensure(&dir, &ctx, &mut random).unwrap();
        assert_eq!(
            u64::from(first.setup_code.is_some()),
            case["warned"].as_u64().unwrap(),
            "{name}: setup code"
        );
        let got = dump(&dir);
        assert_eq!(got, case["expected"], "{name}");
        let second = ensure(&dir, &ctx, &mut random).unwrap();
        assert!(second.setup_code.is_none(), "{name}");
        assert_eq!(dump(&dir), got, "{name}: a second run changed something");
    }
}

/// noevia#4561: a database of an earlier version keeps its passkeys and gets the column, empty.
#[test]
fn an_older_database_gets_made_with_and_loses_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("ui-data");
    let mut fill = |buf: &mut [u8]| buf.fill(7);
    ensure(&dir, &Context::default(), &mut fill).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE passkeys DROP COLUMN made_with;
         INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at)
           VALUES('u','qa','qa','QA','admin','x','w',1,1);
         INSERT INTO passkeys(id,user_id,name,public_key,webauthn_user_id,counter,device_type,backed_up,transports,created_at,last_used_at,rp_id)
           VALUES('k','u','QA key',x'0102','w',3,'singleDevice',0,'[]',4,5,'qa.test');",
    )
    .unwrap();
    let before = rows(&db, "SELECT * FROM passkeys");
    ensure(&dir, &Context::default(), &mut fill).unwrap();
    let mut after = rows(&db, "SELECT * FROM passkeys");
    assert_eq!(
        after[0].as_object_mut().unwrap().remove("made_with"),
        Some(Value::Null)
    );
    assert_eq!(after, before);
}

/// A run that fails after the setup code's file was made leaves neither the file nor anything else:
/// the next run makes a code whose hash is saved (Node's start could always be restarted; once it is
/// gone, a stuck first-run setup could only be repaired by hand).
#[test]
fn a_failed_run_leaves_nothing_half_done() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("ui-data");
    std::fs::create_dir(&dir).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TRIGGER qa_refuse BEFORE INSERT ON settings WHEN NEW.key='setup_code_hash'
           BEGIN SELECT RAISE(ABORT,'qa'); END;",
    )
    .unwrap();
    drop(db);
    let mut fill = |buf: &mut [u8]| buf.fill(7);
    assert!(ensure(&dir, &Context::default(), &mut fill).is_err());
    assert!(
        !dir.join("first-run-setup-code").exists(),
        "the file went with the failed run"
    );
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1, "nothing of the failed run is left");
    db.execute_batch("DROP TRIGGER qa_refuse").unwrap();
    drop(db);
    let booted = ensure(&dir, &Context::default(), &mut fill).unwrap();
    let code = booted.setup_code.unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let hash: String = db
        .query_row(
            "SELECT value FROM settings WHERE key='setup_code_hash'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hash, format!("{:x}", Sha256::digest(code.as_bytes())));
    assert_eq!(
        std::fs::read_to_string(dir.join("first-run-setup-code")).unwrap(),
        format!("{}\n", code.as_str())
    );
}

/// A directory table with `personal` but not `declared_json` (a pair half added elsewhere) is never
/// passed as complete: either the column is added or the run fails.
#[test]
fn a_half_added_directory_pair_is_not_passed_silently() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("ui-data");
    std::fs::create_dir(&dir).unwrap();
    Connection::open(dir.join("cowork.db"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE directory_mcp_servers(id TEXT PRIMARY KEY, registry_name TEXT NOT NULL UNIQUE,
               title TEXT NOT NULL, url TEXT NOT NULL, added_by TEXT, added_at INTEGER NOT NULL,
               headers_enc TEXT, oauth INTEGER NOT NULL DEFAULT 0, personal INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
    let mut fill = |buf: &mut [u8]| buf.fill(7);
    let result = ensure(&dir, &Context::default(), &mut fill);
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let has: bool = db
        .query_row(
            "SELECT count(*) FROM pragma_table_info('directory_mcp_servers') WHERE name='declared_json'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
        == 1;
    assert!(
        has || result.is_err(),
        "declared_json missing after a run that passed"
    );
}

/// `TABLES` is exactly what a boot makes, and `is_booted` says so only after a whole run.
#[test]
fn tables_list_and_is_booted_match_a_boot() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("d");
    assert!(!boot_schema::is_booted(&data).unwrap());
    std::fs::create_dir_all(&data).unwrap();
    Connection::open(data.join("cowork.db"))
        .unwrap()
        .execute_batch("CREATE TABLE users(id TEXT)")
        .unwrap();
    assert!(!boot_schema::is_booted(&data).unwrap());
    std::fs::remove_file(data.join("cowork.db")).unwrap();
    ensure(&data, &Context::default(), &mut |b| b.fill(3)).unwrap();
    assert!(boot_schema::is_booted(&data).unwrap());
    let db = Connection::open(data.join("cowork.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let made: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut want: Vec<String> = boot_schema::TABLES
        .iter()
        .map(|t| (*t).to_string())
        .collect();
    want.sort();
    assert_eq!(made, want);
}

/// The setup code's file appears only after its hash is committed (nfboot2, rs#712 r5): a run that
/// fails once the commit is made leaves a hash and no file, and the next run (no account, no file)
/// makes a new code whose file and hash match. Nothing ever leaves a file whose hash was not saved.
#[test]
fn the_setup_file_follows_the_commit_and_a_lost_file_is_remade() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("ui-data");
    std::fs::create_dir(&dir).unwrap();
    // The temporary name taken by a directory: the write after the commit fails.
    std::fs::create_dir(dir.join("first-run-setup-code.tmp")).unwrap();
    assert!(ensure(&dir, &Context::default(), &mut |b| b.fill(1)).is_err());
    assert!(!dir.join("first-run-setup-code").exists());
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let first: String = db
        .query_row(
            "SELECT value FROM settings WHERE key='setup_code_hash'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(db);
    assert!(boot_schema::is_booted(&dir).unwrap(), "the commit stands");
    std::fs::remove_dir(dir.join("first-run-setup-code.tmp")).unwrap();
    let booted = ensure(&dir, &Context::default(), &mut |b| b.fill(2)).unwrap();
    let code = booted.setup_code.expect("a new code: the file was lost");
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let hash: String = db
        .query_row(
            "SELECT value FROM settings WHERE key='setup_code_hash'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(hash, first);
    assert_eq!(hash, format!("{:x}", Sha256::digest(code.as_bytes())));
    assert_eq!(
        std::fs::read_to_string(dir.join("first-run-setup-code")).unwrap(),
        format!("{}\n", code.as_str())
    );
    assert!(!dir.join("first-run-setup-code.tmp").exists());
    let mode = std::fs::metadata(dir.join("first-run-setup-code"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // A third run keeps the file and makes no code.
    assert!(ensure(&dir, &Context::default(), &mut |b| b.fill(3))
        .unwrap()
        .setup_code
        .is_none());
}

/// One run at a time per data directory: a held `boot-schema.lock` makes `ensure` wait.
#[test]
fn ensure_waits_for_the_boot_lock() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("ui-data");
    std::fs::create_dir(&dir).unwrap();
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(boot_schema::LOCK_FILE))
        .unwrap();
    held.lock().unwrap();
    let d = dir.clone();
    let run =
        std::thread::spawn(move || ensure(&d, &Context::default(), &mut |b| b.fill(4)).map(|_| ()));
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(!run.is_finished(), "ensure ran while the lock was held");
    assert!(!dir.join("cowork.db").exists());
    held.unlock().unwrap();
    run.join().unwrap().unwrap();
    assert!(boot_schema::is_booted(&dir).unwrap());
    assert!(
        dir.join(boot_schema::LOCK_FILE).exists(),
        "the lock file is never removed"
    );
}

/// `is_booted` on a WAL database in a folder the reader cannot write (rs#712 r2): no false 503 for a
/// booted database, closed cleanly (no -wal/-shm) or still open by a writer (-wal and -shm there), and
/// no false 200 for an unbooted one. Skipped as root (root writes through 0555).
#[test]
fn is_booted_reads_a_wal_database_in_a_read_only_folder() {
    let temp = tempfile::tempdir().unwrap();
    let probe = temp.path().join("probe");
    std::fs::create_dir(&probe).unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).unwrap();
    let root = std::fs::write(probe.join("x"), b"").is_ok();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    if root {
        eprintln!("skip: running as root, 0555 does not stop writes");
        return;
    }
    let ro = |d: &Path, on: bool| {
        std::fs::set_permissions(
            d,
            std::fs::Permissions::from_mode(if on { 0o555 } else { 0o700 }),
        )
        .unwrap();
    };
    // Booted, closed cleanly: only cowork.db (and the lock file) left.
    let dir = temp.path().join("booted");
    ensure(&dir, &Context::default(), &mut |b| b.fill(5)).unwrap();
    assert!(!dir.join("cowork.db-wal").exists() && !dir.join("cowork.db-shm").exists());
    let wal: String = Connection::open(dir.join("cowork.db"))
        .unwrap()
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(wal, "wal");
    for f in ["cowork.db-wal", "cowork.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    ro(&dir, true);
    let plain = Connection::open_with_flags(
        dir.join("cowork.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .and_then(|c| {
        c.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
    });
    assert!(
        plain.is_err(),
        "the plain read-only open this guards against still fails here"
    );
    assert!(
        boot_schema::is_booted(&dir).unwrap(),
        "closed cleanly, read-only folder"
    );
    ro(&dir, false);
    // Booted, a writer still open (-wal and -shm there), the folder and both files read-only.
    let writer = Connection::open(dir.join("cowork.db")).unwrap();
    writer
        .execute(
            "UPDATE settings SET value=value WHERE key='instance_id'",
            [],
        )
        .unwrap();
    assert!(dir.join("cowork.db-wal").exists() && dir.join("cowork.db-shm").exists());
    for f in ["cowork.db-wal", "cowork.db-shm"] {
        std::fs::set_permissions(dir.join(f), std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    ro(&dir, true);
    assert!(
        boot_schema::is_booted(&dir).unwrap(),
        "writer open, read-only folder and -shm"
    );
    ro(&dir, false);
    for f in ["cowork.db-wal", "cowork.db-shm"] {
        std::fs::set_permissions(dir.join(f), std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    drop(writer);
    // Not booted (a WAL database with one table), read-only folder: still not ready.
    let half = temp.path().join("half");
    std::fs::create_dir(&half).unwrap();
    let db = Connection::open(half.join("cowork.db")).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.execute_batch("CREATE TABLE users(id TEXT)").unwrap();
    drop(db);
    ro(&half, true);
    assert!(!boot_schema::is_booted(&half).unwrap());
    ro(&half, false);
}
