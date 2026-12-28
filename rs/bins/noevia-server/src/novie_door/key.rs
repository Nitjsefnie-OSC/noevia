//! `noevia-server --novie-door-key <new folder>`: makes her one key for this door, on the server's own command line
//! (server-account `novie_key.rs`). Run it in the running app's container, which has the settings and the database.
//!
//! The token goes into `<new folder>/token` and nowhere else: the folder is made here (0700) and must not exist before,
//! the file is only its owner's (0600). What is printed is the key's id. The folder may not lie in the app's data,
//! which is backed up.

use super::{ACCOUNT_ENV, ENABLE_ENV};
use server_account::novie_key::{self, Refusal};
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "--novie-door-key";

/// Puts the token into a new folder; on any trouble the folder is gone again.
fn put_away(folder: &Path, token: &str) -> std::io::Result<()> {
    std::fs::DirBuilder::new().mode(0o700).create(folder)?;
    let file = folder.join("token");
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .and_then(|mut f| {
            f.write_all(token.as_bytes())?;
            f.write_all(b"\n")?;
            f.sync_all()
        });
    if written.is_err() {
        take_away(folder);
    }
    written
}

fn take_away(folder: &Path) {
    let _ = std::fs::remove_file(folder.join("token"));
    let _ = std::fs::remove_dir(folder);
}

/// Whether `folder` would lie in `data`, however either is spelled.
fn inside(folder: &Path, data: &Path) -> std::io::Result<bool> {
    let parent = folder.parent().unwrap_or(folder);
    Ok(parent.canonicalize()?.starts_with(data.canonicalize()?))
}

/// The exit code. `said` never gets the token.
pub fn run(
    get: impl Fn(&str) -> Option<String>,
    mut args: impl Iterator<Item = OsString>,
    now_ms: i64,
    said: &mut impl Write,
) -> u8 {
    let mut say = |text: &str| {
        let _ = writeln!(said, "noevia-server: {text}");
    };
    let (Some(folder), None) = (args.next().map(PathBuf::from), args.next()) else {
        say(&format!("usage: noevia-server {COMMAND} <new folder>"));
        return 2;
    };
    let value = |name: &str| get(name).unwrap_or_default().trim().to_owned();
    let account = value(ACCOUNT_ENV);
    if value(ENABLE_ENV) != "1" || account.is_empty() {
        say(&format!(
            "no key made: {ENABLE_ENV}=1 and {ACCOUNT_ENV} have to be set here"
        ));
        return 1;
    }
    let data = PathBuf::from(value("UI_DATA_DIR"));
    let apart = folder.is_absolute()
        && folder.file_name().is_some()
        && inside(&folder, &data).is_ok_and(|inside| !inside);
    if !apart {
        say("no key made: want an absolute path of a new folder in an existing one, outside the app's data");
        return 1;
    }
    let writer = match server_store::Writer::open(&data, server_store::RustAuth::owned()) {
        Ok(w) => w,
        Err(e) => {
            say(&format!("no key made: {e}"));
            return 1;
        }
    };
    let mut kept = false;
    let made = novie_key::replace(&writer, &account, now_ms, |token| {
        put_away(&folder, token)?;
        kept = true;
        Ok(())
    });
    match made {
        Ok(made) => {
            say(&format!(
                "key {} made; its token is in the file token of that folder",
                made.id
            ));
            for id in made.ended {
                say(&format!("key {id} has ended"));
            }
            0
        }
        Err(why) => {
            if kept {
                take_away(&folder);
            }
            say(&match why {
                Refusal::Account => {
                    format!("no key made: {ACCOUNT_ENV} is no active administrator here")
                }
                Refusal::NoRoom(why) => format!("no key made: {why}"),
                Refusal::NotKept(e) => format!(
                    "no key made: the folder has to be new and writable ({})",
                    e.kind()
                ),
                Refusal::Store(e) => format!("no key made: {e}"),
            });
            1
        }
    }
}
