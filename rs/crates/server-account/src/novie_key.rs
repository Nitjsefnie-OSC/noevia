//! Novie's key for her door into Noevia (`workspace:novie`; noevia-server `novie_door.rs`), made by whoever has a shell on
//! the server: `noevia-server --novie-door-key <new folder>`. No page and no route makes one.
//!
//! - Only for the one account of the door's setting, while it is an active administrator.
//! - One at a time: the old one ends in the same transaction in which the new one begins to live.
//! - Stored as every service token is ([`crate::service_tokens`]: its digest, the same limits, the same audit rows). The
//!   audit names the command, the scope and the key's id.
//! - The token goes to `keep` and nowhere else: not into an answer, a log, an error or an argument.

use crate::service_tokens::{insert, no_room, scope_names, Expiry, MadeBy, NewToken};
use crate::users::audit;
use crate::util;
use js_json::JValue;
use server_auth::request::SERVICE_PREFIX;
use server_auth::service::{self, Scope};
use server_store::{Reader, StoreError, Writer};
use zeroize::Zeroizing;

/// What the audit detail's `via` names.
pub const VIA: &str = "novie-door-key";
const LABEL: &str = "novie-door";
const SCOPES: [Scope; 1] = [Scope::WorkspaceNovie];

#[derive(Debug)]
pub enum Refusal {
    /// The door's account isn't there, is disabled or is no administrator.
    Account,
    /// The account has six other keys, or another one has this label. The one there was lives on.
    NoRoom(&'static str),
    /// `keep` couldn't put it away. Nothing was changed.
    NotKept(std::io::Error),
    Store(StoreError),
}

impl From<StoreError> for Refusal {
    fn from(e: StoreError) -> Self {
        Refusal::Store(e)
    }
}

/// What there is to say about it. Never the token.
#[derive(Debug, PartialEq, Eq)]
pub struct Made {
    pub id: String,
    /// The keys that ended with it.
    pub ended: Vec<String>,
}

fn may(r: &Reader<'_>, account: &str) -> Result<bool, StoreError> {
    let found = r.row(
        "SELECT id FROM users WHERE id=?1 AND role='admin' AND disabled_at IS NULL",
        [account],
        |row| row.get::<_, String>(0),
    )?;
    Ok(found.is_some())
}

/// The account's keys of this kind, ended ones that no list has swept yet too.
fn held(r: &Reader<'_>, account: &str) -> Result<Vec<String>, StoreError> {
    let rows: Vec<(String, String)> = r.rows(
        &format!(
            "SELECT device_grants.id, device_grants.client_name FROM device_grants WHERE device_grants.user_id=?1 AND {}",
            service::REAL_GRANT_SQL
        ),
        [account],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(rows
        .into_iter()
        .filter(|(_, name)| {
            service::parse_client_name(name).is_some_and(|n| n.scopes.contains(&SCOPES[0]))
        })
        .map(|(id, _)| id)
        .collect())
}

/// Makes the account's one key. `keep` gets the token before it is worth anything, and has to put it away for good.
pub fn replace(
    writer: &Writer,
    account: &str,
    now: i64,
    keep: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<Made, Refusal> {
    if !writer.read(|r| may(r, account))? {
        return Err(Refusal::Account);
    }
    let token = Zeroizing::new(format!("{SERVICE_PREFIX}{}", util::random_token(32)));
    let id = util::random_hex(16);
    keep(&token).map_err(Refusal::NotKept)?;
    let new = NewToken {
        user: account,
        label: LABEL,
        scopes: &SCOPES,
        expiry: Expiry::Never,
        grant: &id,
        token: &token,
        ip: "local",
        agent: VIA,
        made_by: MadeBy::Command(VIA),
    };
    let ended = writer.write(|tx| {
        if !may(&tx.reader(), account)? {
            return Ok(Err(Refusal::Account));
        }
        let old = held(&tx.reader(), account)?;
        if let Some((_, why)) = no_room(&tx.reader(), &new, &old, now)? {
            return Ok(Err(Refusal::NoRoom(why)));
        }
        for id in &old {
            tx.execute("DELETE FROM device_tokens WHERE grant_id=?1", [id])?;
            tx.execute("DELETE FROM device_grants WHERE id=?1", [id])?;
            let detail = JValue::obj([
                ("grantId", JValue::from(id.as_str())),
                ("label", JValue::from(LABEL)),
                ("scopes", scope_names(&SCOPES)),
                ("via", JValue::from(VIA)),
            ]);
            audit(
                tx,
                "service_token.revoke",
                None,
                Some(account),
                &detail,
                now,
            )?;
        }
        insert(tx, &new, now)?;
        Ok(Ok(old))
    })??;
    Ok(Made { id, ended })
}
