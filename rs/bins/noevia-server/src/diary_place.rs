//! Whether a storage or file tool's call touches the Diary folder, or a folder that was it before (noevia#4670). Such a
//! call marks its chat before it runs (tool_runner.rs), as a Diary tool does. The PLACE decides: the folder itself,
//! anything in it, any folder above it, and whatever can't be judged.
//!
//! Node's executor asks the same (core/server/diary-place.cjs); both are held to
//! core/contracts/diary-place.v1.vectors.json.

use crate::App;
use js_json::JValue;
use prompt_framing::js::{decode_uri_component, units};
use server_auth::{Credential, Identity, PublicUser};
use server_storage_reads::owner_secret::{egress_projection, EgressStorage};
use server_store::former_diary::Former;
use std::sync::Arc;

/// noevia's own file tools (crates/storage-tools): their paths start at the connection's address.
fn own_tool(name: &str) -> bool {
    [
        "storage_list_folder",
        "storage_read_file",
        "storage_find_files",
        "storage_write_file",
        "storage_create_folder",
        "storage_delete_file",
    ]
    .contains(&name)
}

/// Whether `name` is one of them, or one of the Nextcloud server's file tools, whose paths start at the top of the
/// person's files.
pub fn is_storage_tool(name: &str) -> bool {
    own_tool(name) || name.starts_with("nc_webdav_") || name.starts_with("nc_share_")
}

/// Whether the call of a storage tool ([`is_storage_tool`]) can touch a Diary place. `None`: the connection could not be
/// read, so the place can't be judged.
pub fn touches(name: &str, args: &JValue, storage: Option<EgressStorage>) -> bool {
    let Some(mut at) = storage else {
        return true;
    };
    // No storage is connected: neither kind of tool has anything to read there.
    if at.kind == "local" {
        return false;
    }
    if own_tool(name) {
        at.base_url = String::new();
        at.former = at
            .former
            .iter()
            .flat_map(|f| f.shut.iter())
            .map(|folder| Former {
                id: String::new(),
                base: String::new(),
                folder: folder.clone(),
                shut: Vec::new(),
            })
            .collect();
    }
    let mut strange = false;
    let plain = plain("", args, &mut strange);
    let Some(text) = js_json::stringify(&plain) else {
        return true;
    };
    // The outside providers' own guard (#452, #4540), asked as for a search: that also refuses a folder above, no folder
    // at all, a file named by its id, and everything where the Diary folder can't be worked out.
    let outside = provider_egress::Provider {
        external: true,
        ..Default::default()
    };
    strange
        || provider_egress::tool_refusal(
            Some(&outside),
            &units("nc_webdav_find_by_name"),
            &chat_egress::Value::Str(units(&text)),
            Some(&crate::chat_provider::egress_storage(&at)),
        )
        .is_some()
}

/// The arguments as they are judged: a file's or a comment's text left out, and no spaces around a name (some servers and
/// our own path rule drop them, so the names can't be told apart). `strange` is set at a link that can't be judged.
fn plain(key: &str, value: &JValue, strange: &mut bool) -> JValue {
    match value {
        JValue::Str(_) if key == "content" || key == "message" => JValue::from(""),
        JValue::Str(s) => {
            *strange |= strange_link(s);
            let parts: Vec<&str> = s
                .split(['/', '\\'])
                // As JavaScript's trim.
                .map(|p| {
                    p.trim_matches(|c: char| {
                        (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
                    })
                })
                .collect();
            JValue::Str(parts.join("/"))
        }
        JValue::Arr(items) => JValue::Arr(items.iter().map(|v| plain("", v, strange)).collect()),
        JValue::Obj(pairs) => JValue::Obj(
            pairs
                .iter()
                .map(|(k, v)| (k.clone(), plain(k, v, strange)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A link that isn't one to the person's own files names a place nobody can tell.
fn strange_link(text: &str) -> bool {
    let mut text = units(text);
    for _ in 0..3 {
        match decode_uri_component(&text) {
            Some(t) => text = t,
            None => break,
        }
    }
    let text = String::from_utf16_lossy(&text).to_ascii_lowercase();
    let own_files = || {
        text.match_indices("remote.php/").any(|(at, found)| {
            let rest = text.get(at + found.len()..).unwrap_or("");
            rest.strip_prefix("webdav")
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
                || rest
                    .strip_prefix("dav/files/")
                    .is_some_and(|r| !r.is_empty() && !r.starts_with('/'))
        })
    };
    (text.contains("://") || text.contains(".php/")) && !own_files()
}

/// [`touches`] for the account `user`, its connection read here (blocking).
pub fn touched(app: &Arc<App>, user: &str, name: &str, args: &JValue) -> bool {
    touches(name, args, connection(app, user))
}

/// The account's storage address and Diary places; its credential is never opened.
fn connection(app: &Arc<App>, user: &str) -> Option<EgressStorage> {
    let role = crate::text_write_op::account_role(app, user).ok()??;
    let identity = Identity {
        user: PublicUser {
            id: user.to_owned(),
            username: String::new(),
            display_name: String::new(),
            role,
            disabled: false,
            diary_enabled: false,
            onboarded: true,
        },
        account_role: role,
        credential: Credential::Legacy,
    };
    let store = app.identity.store_blocking().ok()?;
    egress_projection(&store, &identity).ok()
}

/// What a call that would touch the Diary answers when its chat can't be marked (Node's `UNMARKED_TEXT`).
pub const UNMARKED: &str = "ERROR: This tool was not run: it may reach your Diary folder, and this chat could not be marked as using the Diary. Nothing was read or changed.";

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../../core/contracts/diary-place.v1.vectors.json");

    /// The same table Node is held to (core/server/diary-place-4670.test.cjs). Made-up places.
    #[test]
    fn the_place_decides_as_in_node() {
        let table: Value = serde_json::from_str(VECTORS).unwrap();
        let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
        let (mut ran, mut inside) = (0, 0);
        for row in table["cases"].as_array().unwrap() {
            let s = &table["storages"][row["storage"].as_str().unwrap()];
            // Nothing to read, or a list that can't be read: the projection is an error here.
            let unread = s.is_null() || s.get("formerFolders").is_some_and(Value::is_null);
            let storage = (!unread).then(|| EgressStorage {
                kind: text(&s["kind"]),
                corpus_root: text(&s["corpusRoot"]),
                base_url: text(&s["baseUrl"]),
                former: s["formerFolders"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|f| Former {
                        id: String::new(),
                        base: text(&f["base"]),
                        folder: text(&f["folder"]),
                        shut: f["shut"].as_array().unwrap().iter().map(text).collect(),
                    })
                    .collect(),
            });
            let name = row["tool"].as_str().unwrap();
            let args = js_json::parse(&row["args"].to_string()).unwrap();
            let got = is_storage_tool(name) && touches(name, &args, storage);
            assert_eq!(got, row["touches"].as_bool().unwrap(), "{row}");
            ran += 1;
            inside += usize::from(got);
        }
        assert!(
            ran > 60 && inside > 30 && ran - inside > 20,
            "{ran} {inside}"
        );
    }
}
