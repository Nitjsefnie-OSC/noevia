//! `DELETE /api/projects/{id}/files` (sbstndalton/noevia#2191 round 3, group `rust-project-files`):
//! core routes/projects.cjs's delete of one source file from the user's storage, answer for answer.
//!
//! In Node's order: the id percent-decoded (a bad escape is Node's URIError, 500); getProject (its
//! self-heal saved, [`crate::originals::project`]); 404 `no such project`; the body read as
//! http.cjs `readJson` reads it (empty is `{}`, not JSON 400 `invalid JSON`, past 1 MiB 413); not an
//! object 400; `String(body.path || '')` empty 400 `a path is required`; `ownsFile` refused 400
//! (only a file directly in a folder the project has attached, or one noevia stored in a type group
//! of its own folder, or, sbstndalton/noevia-web#356, a free chat's own upload kept in noevia without
//! storage: [`owns_local_chat_attachment`], deleted with no storage call); no browsable storage 400; storage-client.cjs `deleteFile` (a folder refused,
//! conditional on the file's ETag), its failure worded as routes/projects.cjs `replyStorageFailure`
//! words it or as the error's own status and message. A chat's own file that one of its stored messages names is
//! refused before the storage is asked (409 `fileInMessage`, [`kept_by_messages`]; not in Node). Then the file leaves the list (saved under
//! the projects.json lock), and only once that is on disk (#1914) its document pages, upload
//! original and images go (document-sources.cjs and uploads.cjs `prune`: an image a chat still
//! names is retired, not deleted) and its RAG rows are queued for removal in the index outbox (an
//! `unindex` job: rag.cjs `deleteProjectFile` runs in core, which skips it if a file of that name
//! is listed again by then). A failure of that last save is `could not remove the file from the
//! project; nothing was changed`. 200 `{ ok: true, path }`.
//!
//! Not serialized against a core source operation on the same project (core's source lock is
//! in-process): the save is a read-modify-write of the current projects.json under its lock, and
//! core merges its own saves against the stored version (project-store-client.cjs), so neither side
//! loses the other's change; a pending core prune is not waited for.
use crate::js;
use crate::outbox;
use crate::project_storage::{FileError, Remote, GROUPS};
use crate::store;
use crate::{chats, Ctx, Reply};
use js_json::{wtf16, JValue};
use std::collections::BTreeSet;
use std::path::Path;

/// http.cjs readBody's default limit (readJson).
pub const BODY_LIMIT: usize = 1024 * 1024;
const PRUNE_FAILED: &str = "could not remove the file from the project; nothing was changed";
const NOT_OWNED: &str =
    "That file is not in any folder attached to this project, so it cannot be deleted from here.";

/// JS `String(v)` for the values a JSON body holds.
pub(crate) fn js_string(v: &JValue) -> String {
    match v {
        JValue::Str(s) => s.clone(),
        JValue::Num(n) => js_json::number_to_string(*n),
        JValue::Bool(b) => b.to_string(),
        JValue::Null => "null".into(),
        JValue::Arr(items) => items
            .iter()
            .map(|i| {
                if i.is_nullish() {
                    String::new()
                } else {
                    js_string(i)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        JValue::Obj(_) => "[object Object]".into(),
        _ => "undefined".into(),
    }
}

/// `String(x)` of a stored folder value (`${folder}`).
fn folder_text(v: &JValue) -> String {
    match v {
        JValue::Str(s) => s.clone(),
        other => js_string(other),
    }
}

/// projects.cjs `ownsFile(project, target)`.
pub fn owns_file(project: &JValue, target: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    match storage_path::safe_relative_path(target) {
        Ok(p) if p == target => {}
        _ => return false,
    }
    let folder = project.get("projectFolder");
    let own = folder_text(folder);
    if let JValue::Arr(files) = project.get("files") {
        let stored = files.iter().any(|f| {
            f.truthy()
                && f.get("name").as_str() == Some(target)
                && f.get("attachment").truthy()
                && f.get("source") == folder
                && GROUPS.iter().any(|g| {
                    let prefix = format!("{own}/{g}/");
                    target.starts_with(&prefix) && target.len() > prefix.len()
                })
        });
        if stored {
            return true;
        }
    }
    let mut folders: Vec<String> = Vec::new();
    if folder.truthy() {
        folders.push(own);
    }
    if let JValue::Arr(list) = project.get("sourceFolders") {
        folders.extend(list.iter().filter(|f| f.truthy()).map(folder_text));
    }
    folders.iter().any(|folder| {
        let prefix = format!("{folder}/");
        target
            .strip_prefix(&prefix)
            .is_some_and(|rel| !rel.is_empty() && !rel.contains('/') && rel != "." && rel != "..")
    })
}

/// A free chat's own upload that never reached storage (sbstndalton/noevia-web#356): the account has
/// no browsable storage, so the file is kept in noevia alone, named by its plain name, with its upload
/// `attachment` record and no `source` folder. Such a file is not in any folder, so [`owns_file`] says
/// no; it is still the chat's own and the composer must be able to take it back before it is sent.
/// Only a chat's attachments project (`cowork-chat-context-<chat id>`, never the Diary's) and only a
/// name the project's own list holds (so nothing outside the list, no path) qualifies. The project is
/// the signed-in user's own (the per-user projects.json), so no other account's file is reachable.
pub fn owns_local_chat_attachment(project: &JValue, target: &str) -> bool {
    let id = project.get("id").as_str().unwrap_or("");
    let Some(chat) = id.strip_prefix(crate::context::CONTEXT_PREFIX) else {
        return false;
    };
    if chat.is_empty() || chat.starts_with("diary-") || chat.starts_with("diary_") {
        return false;
    }
    if target.is_empty() || target.contains('/') {
        return false;
    }
    match storage_path::safe_relative_path(target) {
        Ok(p) if p == target => {}
        _ => return false,
    }
    matches!(project.get("files"), JValue::Arr(files) if files.iter().any(|f| {
        f.truthy()
            && f.get("name").as_str() == Some(target)
            && f.get("attachment").truthy()
            && !f.get("source").truthy()
    }))
}

/// routes/projects.cjs STORAGE_FAILURE, by storage-client.cjs `storageFailure` kind.
fn failure_reply(e: &FileError) -> Reply {
    let (status, code, error) = match e.kind {
        Some("login") => (502, "storageLoginRejected", "Storage login rejected. Check your storage credentials in Settings → Diary & storage."),
        Some("forbidden") => (502, "storageForbidden", "Storage refused access to this folder. Check its sharing and permissions in your storage app, then retry."),
        Some("throttled") => (503, "storageThrottled", "Storage is limiting logins from noevia after too many failed attempts. Wait a few minutes, then retry."),
        Some("timeout") => (504, "storageTimeout", "Storage did not answer in time. Try again shortly."),
        Some("unreachable") => (502, "storageUnreachable", "Storage could not be reached. Check the server address and that it is online, then retry."),
        _ => return Reply::error(e.status, &e.message),
    };
    let mut fields = vec![
        ("error", JValue::Str(error.into())),
        ("code", JValue::Str(code.into())),
    ];
    if e.kind == Some("throttled") {
        // Node's deleteFile errors carry no Retry-After: its default wait.
        fields.push(("retryAfter", JValue::Num(60.0)));
    }
    Reply::json(
        status,
        wtf16::stringify(&JValue::obj(fields)).unwrap_or_default(),
    )
}

/// Regular files and symlinks of `dir` (never followed, never a directory).
fn entries(dir: &Path) -> Vec<(String, std::path::PathBuf)> {
    let Ok(md) = std::fs::symlink_metadata(dir) else {
        return Vec::new();
    };
    if !md.is_dir() {
        return Vec::new();
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    read.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .collect()
}

/// document-sources.cjs `prune(workspace, project)`. noevia#2798: nothing is removed while another
/// operation of the project holds a marker ([`crate::in_progress`]); `project` must have been read
/// under the projects.json lock held across this call, or after it (see [`document_entries`]).
pub(crate) fn prune_documents(dir: &Path, project: &JValue) {
    let id = project.get("id").as_str().unwrap_or("");
    let present = document_entries(dir, id);
    if crate::in_progress::busy(dir, id) {
        return;
    }
    prune_listed_documents(dir, project, present, None);
}

/// Step 1 of [`crate::in_progress`]'s rule for a cleanup that reads its list itself: the stored
/// originals of `id` a cleanup may remove, listed BEFORE the marker check (then the list is read).
pub(crate) fn document_entries(dir: &Path, id: &str) -> Vec<(String, std::path::PathBuf)> {
    entries(&crate::lifecycle::documents_dir(dir, id))
}

/// [`prune_documents`]' removal, of the files `present` lists only.
/// `read_at`: for a list read without the projects.json lock, its stamp taken before the read.
pub(crate) fn prune_listed_documents(
    dir: &Path,
    project: &JValue,
    present: Vec<(String, std::path::PathBuf)>,
    read_at: Option<&crate::in_progress::ListStamp>,
) {
    let id = project.get("id").as_str().unwrap_or("");
    let mut keep = BTreeSet::new();
    if let JValue::Arr(files) = project.get("files") {
        for f in files {
            let d = f.get("document");
            if !d.truthy() {
                continue;
            }
            for k in ["version", "availableVersion"] {
                if let Some(v) = d.get(k).as_str().filter(|v| !v.is_empty()) {
                    keep.insert(format!("{v}.json"));
                }
            }
            for k in ["byteHash", "availableByteHash"] {
                if let Some(v) = d.get(k).as_str().filter(|v| !v.is_empty()) {
                    keep.insert(format!("{v}.pdf"));
                }
            }
        }
    }
    // #1726: `<version>.fig<n>.<ext>` of a kept version.
    let kept_figure = |name: &str| {
        let b = name.as_bytes();
        let Some(head) = name.get(..64) else {
            return false;
        };
        if !head
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return false;
        }
        let Some(rest) = name.get(64..).and_then(|r| r.strip_prefix(".fig")) else {
            return false;
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let ext = rest.get(digits..).unwrap_or("");
        (1..=3).contains(&digits)
            && matches!(ext, ".png" | ".jpg" | ".webp")
            && b.len() > 64
            && keep.contains(&format!("{head}.json"))
    };
    let victims = present
        .into_iter()
        .filter(|(name, _)| !keep.contains(name) && !kept_figure(name))
        .map(|(_, path)| path)
        .collect();
    crate::in_progress::remove_unless_busy(dir, id, victims, read_at);
}

/// uploads.cjs `prune(workspace, project)`, on the project in the list (its assets lists changed
/// in place); the files it removes are removed here too.
/// noevia#2798: as [`prune_documents`], nothing changes while another operation holds a marker.
pub(crate) fn prune_uploads(dir: &Path, project: &mut JValue, now_ms: i64) {
    let id = project.get("id").as_str().unwrap_or("").to_owned();
    let uploads_present = entries(&crate::lifecycle::uploads_dir(dir, &id));
    let assets_present = entries(&store::asset_dir(dir, &id));
    if crate::in_progress::busy(dir, &id) {
        return;
    }
    let files: Vec<JValue> = match project.get("files") {
        JValue::Arr(a) => a.clone(),
        _ => Vec::new(),
    };
    let keep: BTreeSet<String> = files
        .iter()
        .filter_map(|f| f.get("attachment").get("id").as_str().map(str::to_owned))
        .filter(|s| !s.is_empty())
        .collect();
    let mut victims: Vec<std::path::PathBuf> = uploads_present
        .into_iter()
        .filter(|(name, _)| !keep.contains(name))
        .map(|(_, path)| path)
        .collect();
    let live: BTreeSet<String> = files
        .iter()
        .filter_map(|f| f.get("name").as_str().map(str::to_owned))
        .collect();
    let assets: Vec<JValue> = match project.get("assets") {
        JValue::Arr(a) => a.clone(),
        _ => Vec::new(),
    };
    let orphaned = |a: &JValue| {
        a.get("sourceName").truthy()
            && !a
                .get("sourceName")
                .as_str()
                .is_some_and(|n| live.contains(n))
    };
    // retire(project, assets whose source is gone)
    let mut retired: Vec<JValue> = match project.get("retiredAssets") {
        JValue::Arr(a) => a.clone(),
        _ => Vec::new(),
    };
    let leaving: Vec<&JValue> = assets.iter().filter(|a| orphaned(a)).collect();
    if !leaving.is_empty() {
        let known: BTreeSet<String> = retired
            .iter()
            .filter_map(|a| a.get("id").as_str().map(str::to_owned))
            .collect();
        for a in leaving {
            let Some(aid) = a.get("id").as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            if known.contains(aid) {
                continue;
            }
            let mut copy = a.clone();
            store::set(&mut copy, "retiredAt", JValue::Num(now_ms as f64));
            retired.push(copy);
        }
    }
    let current: Vec<JValue> = assets.into_iter().filter(|a| !orphaned(a)).collect();
    let current_ids: BTreeSet<String> = current
        .iter()
        .filter_map(|a| a.get("id").as_str().map(str::to_owned))
        .collect();
    store::set(project, "assets", JValue::Arr(current));
    let names: Vec<(String, std::path::PathBuf)> = assets_present
        .into_iter()
        .filter(|(n, _)| !current_ids.contains(n))
        .collect();
    let referenced = referenced_assets(dir, project, &names);
    retired.retain(|a| a.get("id").as_str().is_some_and(|i| referenced.contains(i)));
    if retired.is_empty() {
        if let JValue::Obj(items) = project {
            items.retain(|(k, _)| k != "retiredAssets");
        }
    } else {
        store::set(project, "retiredAssets", JValue::Arr(retired));
    }
    victims.extend(
        names
            .into_iter()
            .filter(|(name, _)| !referenced.contains(name))
            .map(|(_, path)| path),
    );
    crate::in_progress::remove_unless_busy(dir, &id, victims, None);
}

/// uploads.cjs `referencedAssets`: the candidate ids named anywhere in the project's transcripts.
fn referenced_assets(
    dir: &Path,
    project: &JValue,
    candidates: &[(String, std::path::PathBuf)],
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    if candidates.is_empty() {
        return found;
    }
    let JValue::Arr(chats) = project.get("chats") else {
        return found;
    };
    for chat in chats {
        let id = match chat {
            JValue::Obj(_) => chat.get("id").as_str(),
            other => other.as_str(),
        };
        let Some(id) = id.filter(|s| !s.is_empty()) else {
            continue;
        };
        let file = crate::history::history_file(dir, &crate::history::safe_chat_id(id));
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for (c, _) in candidates {
            if text.contains(c.as_str()) {
                found.insert(c.clone());
            }
        }
        if found.len() == candidates.len() {
            break;
        }
    }
    found
}

/// Why a chat's own file stays: a stored message has it, or its messages cannot be read.
#[derive(Debug, PartialEq, Eq)]
enum Kept {
    InMessage,
    Unreadable,
}

/// Whether `entry`, an answer, version or later message stored inside it names the file by one of `names`.
fn names_file(entry: &JValue, names: &[&str]) -> bool {
    let listed = matches!(entry.get("files"), JValue::Arr(files) if files.iter().any(|f| f.as_str().is_some_and(|f| names.contains(&f))));
    listed
        || ["answers", "branches", "tail"].iter().any(|list| {
            matches!(entry.get(list), JValue::Arr(items) if items.iter().any(|i| names_file(i, names)))
        })
}

/// The names a message can know the stored file `target` by: the last part of its path, and the name it was sent
/// under when the upload made a smaller file of another name of it (upload.rs `prepare`).
fn sent_names<'a>(project: &'a JValue, target: &'a str) -> Vec<&'a str> {
    let mut names = vec![target.rsplit('/').next().unwrap_or(target)];
    if let JValue::Arr(files) = project.get("files") {
        names.extend(
            files
                .iter()
                .filter(|f| f.get("name").as_str() == Some(target))
                .filter_map(|f| {
                    let reduction = f.get("attachment").get("reduction");
                    reduction.get("originalName").as_str()
                }),
        );
    }
    names
}

/// Whether the stored messages of the chat `safe`, archived ones too, let the file of these `names` go. The caller
/// holds the transcript lock. A chat without a transcript has no message; one that is there and cannot be read keeps the
/// file. A line of the archive that was cut short is passed over, as every reader of it does.
fn kept_by_messages(dir: &Path, safe: &str, names: &[&str]) -> Option<Kept> {
    let bytes = |file: &Path| crate::transcript::read_archive(file).map_err(|_| ());
    let read = || -> Result<bool, ()> {
        let mut found = false;
        if let Some(stored) = bytes(&crate::history::history_file(dir, safe))? {
            let stored = String::from_utf8(stored).map_err(|_| ())?;
            let parsed = wtf16::parse(&stored).map_err(|_| ())?;
            let JValue::Arr(history) = parsed.get("history") else {
                return Err(());
            };
            found = history.iter().any(|m| names_file(m, names));
        }
        if let Some(archived) = bytes(&crate::history::archive_file(dir, safe))? {
            let text = String::from_utf8_lossy(&archived);
            let entries = crate::transcript::archived_entries(&text).map_err(|_| ())?;
            found |= entries.iter().any(|m| names_file(m, names));
        }
        Ok(found)
    };
    match read() {
        Ok(false) => None,
        Ok(true) => Some(Kept::InMessage),
        Err(()) => Some(Kept::Unreadable),
    }
}

fn kept_reply(why: &Kept) -> Reply {
    let (code, error) = match why {
        Kept::InMessage => (
            "fileInMessage",
            "A message of this chat has this file, so it was not deleted.",
        ),
        Kept::Unreadable => (
            "messagesUnreadable",
            "This chat's messages cannot be read, so the file was not deleted.",
        ),
    };
    Reply::json(
        409,
        wtf16::stringify(&JValue::obj([
            ("error", JValue::Str(error.into())),
            ("code", JValue::Str(code.into())),
        ]))
        .unwrap_or_default(),
    )
}

/// DELETE /api/projects/{id}/files. `raw` is the id segment as the URL spelled it; `body` was read
/// up to [`BODY_LIMIT`] (`over` past it); `remote` opens the user's storage.
pub fn delete(
    ctx: Ctx<'_>,
    raw: &str,
    body: &[u8],
    over: bool,
    remote: &crate::project_storage::OpenRemote<'_>,
) -> Reply {
    let Some(id) = js::decode_uri_component(raw) else {
        return Reply::internal();
    };
    let (dir, project) = match crate::originals::project(ctx, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(project) = project else {
        return Reply::error(404, "no such project");
    };
    if over {
        return Reply::error(413, "Request exceeds size limit");
    }
    let text = String::from_utf8_lossy(body);
    let parsed = if text.is_empty() {
        JValue::Obj(Vec::new())
    } else {
        match wtf16::parse(&text) {
            Ok(v) => v,
            Err(_) => return chats::invalid_json(),
        }
    };
    if !matches!(parsed, JValue::Obj(_)) {
        return Reply::error(400, "request body must be a JSON object");
    }
    let path = parsed.get("path");
    let target = if path.truthy() {
        js_string(path)
    } else {
        String::new()
    };
    if target.is_empty() {
        return Reply::error(400, "a path is required");
    }
    // A chat's own upload kept in noevia alone has nothing in storage to delete.
    let in_folder = owns_file(&project, &target);
    let local_only = !in_folder && owns_local_chat_attachment(&project, &target);
    if !in_folder && !local_only {
        return Reply::error(400, NOT_OWNED);
    }
    // A chat's file that a stored message names stays. The transcript lock covers the whole look, and the delete of a
    // file kept in noevia alone. Not a call to the storage: every save of the account would wait for it and give up.
    let mut held = None;
    if let Some(chat) = id.strip_prefix(crate::context::CONTEXT_PREFIX) {
        held = match crate::transcript::lock_user(&dir) {
            Ok(lock) => Some(lock),
            Err(e) => return chats::store_failure(&e),
        };
        let names = sent_names(&project, &target);
        if let Some(why) = kept_by_messages(&dir, &crate::history::safe_chat_id(chat), &names) {
            return kept_reply(&why);
        }
    }
    let mut answer: Option<Reply> = None;
    if !local_only {
        drop(held.take());
        remote(&mut |r: &Remote<'_>| {
            answer = Some(match r {
                Remote::None => Reply::error(400, "no browsable storage connected"),
                Remote::S3 => Reply::error(400, "deleting from S3 is not supported"),
                Remote::Refused(status, message) => Reply::error(*status, message),
                Remote::Dav(storage) => match storage.delete_file(&target) {
                    Ok(_) => return,
                    Err(e) => failure_reply(&e),
                },
            });
        });
    }
    if let Some(reply) = answer {
        return reply;
    }
    // The file leaves the list first (on disk before anything else goes, #1914).
    let first = store::update(&dir, ctx.switch, |projects| {
        let Some(p) = store::find_mut(projects, &id) else {
            return (false, false);
        };
        let kept: Vec<JValue> = match p.get("files") {
            JValue::Arr(files) => files
                .iter()
                .filter(|f| f.get("name").as_str() != Some(target.as_str()))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        store::set(p, "files", JValue::Arr(kept));
        (true, true)
    });
    let listed = match first {
        Ok(v) => v,
        Err(e) => return chats::store_failure(&e),
    };
    if listed {
        let second = store::update(&dir, ctx.switch, |projects| {
            let Some(p) = store::find_mut(projects, &id) else {
                return (Ok(false), false);
            };
            prune_documents(&dir, p);
            prune_uploads(&dir, p, ctx.now_ms);
            let still = !matches!(p.get("files"), JValue::Arr(files) if files.iter().any(|f| f.get("name").as_str() == Some(target.as_str())));
            (Ok(still), true)
        });
        match second {
            Ok(Ok(true)) => {
                let job = outbox::Job {
                    kind: "unindex",
                    project: &id,
                    file: Some(&target),
                    payload: None,
                };
                if let Err(e) = outbox::enqueue(&dir, &[job], ctx.now_ms) {
                    eprintln!("noevia-server: index outbox write failed for a removed file: {e:?}");
                }
            }
            Ok(Ok(false)) => {}
            Ok(Err(())) => return Reply::error(500, PRUNE_FAILED),
            Err(e) => return chats::save_failure(&e, PRUNE_FAILED),
        }
    }
    Reply::json(
        200,
        wtf16::stringify(&JValue::obj([
            ("ok", JValue::Bool(true)),
            ("path", JValue::Str(target)),
        ]))
        .unwrap_or_default(),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    fn p(text: &str) -> JValue {
        wtf16::parse(text).unwrap()
    }

    #[test]
    fn owns_file_is_cores_rule() {
        let project = p(
            r#"{"projectFolder":"root/p","sourceFolders":["root/p","shared/docs"],
            "files":[{"name":"root/p/Text/sub/a.md","attachment":{"id":"x"},"source":"root/p"},
                     {"name":"root/p/Text/b.md","source":"root/p"}]}"#,
        );
        assert!(
            owns_file(&project, "root/p/Text/sub/a.md"),
            "a stored file in a type group, nested"
        );
        assert!(
            !owns_file(&project, "root/p/Text/b.md"),
            "no attachment: only direct children count"
        );
        assert!(owns_file(&project, "root/p/c.md"));
        assert!(owns_file(&project, "shared/docs/n.txt"));
        for bad in [
            "",
            "shared/docs",
            "shared/docs/",
            "shared/docs/x/y.md",
            "shared/docs/../x",
            "/root/p/c.md",
            "root/p/./c.md",
            "other/c.md",
            "root/p//c.md",
        ] {
            assert!(!owns_file(&project, bad), "{bad}");
        }
        // A direct child that is a folder is owned here (as in core); storage's check refuses it.
        assert!(owns_file(&project, "root/p/Text"));
        // Without a folder of its own, only the attached ones.
        let bare = p(r#"{"sourceFolders":[7,"s"],"files":[]}"#);
        assert!(owns_file(&bare, "7/a.md"));
        assert!(owns_file(&bare, "s/a.md"));
        assert!(!owns_file(&bare, "undefined/Text/a.md"));
    }

    #[test]
    fn a_chat_context_upload_kept_without_storage_is_owned_by_its_chat_only() {
        let chat = p(r#"{"id":"cowork-chat-context-c1","files":[
                {"name":"a.txt","attachment":{"id":"x"}},
                {"name":"stored.txt","attachment":{"id":"y"},"source":"root/p"},
                {"name":"plain.txt"},
                {"name":"dir/in.txt","attachment":{"id":"z"}}]}"#);
        assert!(owns_local_chat_attachment(&chat, "a.txt"));
        assert!(!owns_file(&chat, "a.txt"), "it is in no folder");
        // A file a storage sync listed, one with no upload record, one not in the list, a path.
        for bad in [
            "stored.txt",
            "plain.txt",
            "missing.txt",
            "dir/in.txt",
            "../a.txt",
            "",
            "a.txt/",
            "./a.txt",
        ] {
            assert!(!owns_local_chat_attachment(&chat, bad), "{bad}");
        }
        // Not a chat's attachments project: an ordinary project, the Diary's, and a bare prefix.
        for id in [
            "p1",
            "cowork-chat-context-diary-2026",
            "cowork-chat-context-diary_x",
            "cowork-chat-context-",
            "cowork-diary-extras",
        ] {
            let other = p(&format!(
                r#"{{"id":"{id}","files":[{{"name":"a.txt","attachment":{{"id":"x"}}}}]}}"#
            ));
            assert!(!owns_local_chat_attachment(&other, "a.txt"), "{id}");
        }
        assert!(!owns_local_chat_attachment(
            &p(r#"{"files":[{"name":"a.txt","attachment":{"id":"x"}}]}"#),
            "a.txt"
        ));
    }

    #[test]
    fn js_string_matches_string_of_a_json_value() {
        assert_eq!(js_string(&p("5")), "5");
        assert_eq!(js_string(&p("1.5e300")), "1.5e+300");
        assert_eq!(js_string(&p("true")), "true");
        assert_eq!(js_string(&p("[1,null,\"a\"]")), "1,,a");
        assert_eq!(js_string(&p("{}")), "[object Object]");
    }

    #[test]
    fn prune_keeps_what_the_list_still_names_and_retires_referenced_images() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let docs = crate::lifecycle::documents_dir(dir, "p");
        let ups = crate::lifecycle::uploads_dir(dir, "p");
        let assets = store::asset_dir(dir, "p");
        for d in [&docs, &ups, &assets] {
            std::fs::create_dir_all(d).unwrap();
        }
        let v = "a".repeat(64);
        let gone = "b".repeat(64);
        for n in [
            format!("{v}.json"),
            format!("{v}.fig1.png"),
            format!("{gone}.json"),
            format!("{gone}.fig2.png"),
            "x.pdf".into(),
        ] {
            std::fs::write(docs.join(n), "d").unwrap();
        }
        std::fs::create_dir(docs.join("nested")).unwrap();
        for n in ["keep-id", "gone-id"] {
            std::fs::write(ups.join(n), "u").unwrap();
        }
        for n in ["img-live", "img-said", "img-unsaid"] {
            std::fs::write(assets.join(n), "i").unwrap();
        }
        std::fs::write(
            dir.join("history-c1.json"),
            r#"{"history":[{"content":"see img-said"}]}"#,
        )
        .unwrap();
        let mut project = p(&format!(
            r#"{{"id":"p","chats":[{{"id":"c1"}}],"files":[{{"name":"k.pdf","attachment":{{"id":"keep-id"}},"document":{{"version":"{v}"}}}}],
            "assets":[{{"id":"img-live","sourceName":"k.pdf"}},{{"id":"img-said","sourceName":"gone.pdf"}},{{"id":"img-unsaid","sourceName":"gone.pdf"}},{{"id":"img-paste"}}]}}"#
        ));
        prune_documents(dir, &project);
        prune_uploads(dir, &mut project, 42);
        let left = |d: &Path| {
            let mut n: Vec<String> = std::fs::read_dir(d)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            n.sort();
            n
        };
        assert_eq!(
            left(&docs),
            vec![
                format!("{v}.fig1.png"),
                format!("{v}.json"),
                "nested".to_string()
            ]
        );
        assert_eq!(left(&ups), vec!["keep-id"]);
        assert_eq!(left(&assets), vec!["img-live", "img-said"]);
        let ids = |k: &str| match project.get(k) {
            JValue::Arr(a) => a
                .iter()
                .map(|x| x.get("id").as_str().unwrap().to_string())
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        assert_eq!(ids("assets"), vec!["img-live", "img-paste"]);
        assert_eq!(ids("retiredAssets"), vec!["img-said"]);
        assert!(wtf16::stringify(&project)
            .unwrap()
            .contains(r#""retiredAt":42"#));
        // Nothing retired and nothing referenced: the key goes.
        let mut quiet = p(r#"{"id":"q","files":[],"retiredAssets":[{"id":"old"}]}"#);
        prune_uploads(dir, &mut quiet, 1);
        assert!(matches!(quiet.get("retiredAssets"), JValue::Undefined));
    }

    // ── a chat's file that a message names ──────────────────────────────────────────────────

    const USER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

    /// A storage that says what was asked of it, and whether the transcript lock was free then.
    struct Dav {
        dir: std::path::PathBuf,
        calls: std::cell::RefCell<Vec<(String, bool)>>,
    }
    impl crate::project_storage::ProjectStorage for Dav {
        fn create_folder(&self, _: &str) -> Result<bool, String> {
            unreachable!()
        }
        fn write_new(&self, _: &str, _: &[u8]) -> Result<(), String> {
            unreachable!()
        }
        fn remove_empty_folder(&self, _: &str) -> Result<(bool, &'static str), String> {
            unreachable!()
        }
        fn delete_file(&self, path: &str) -> Result<bool, FileError> {
            let clock = std::cell::Cell::new(0);
            let free = crate::lock::acquire_with(
                &self.dir.join(crate::transcript::LOCK_NAME),
                &|| clock.replace(i64::MAX),
                &|_| (),
            )
            .is_ok();
            self.calls.borrow_mut().push((path.to_owned(), free));
            Ok(false)
        }
    }

    /// One account: chat `c1` with a file in the storage and one in noevia alone, and a project.
    struct Account {
        root: tempfile::TempDir,
        dav: Dav,
    }
    const PROJECTS: &str = r#"{"projects":[
        {"id":"cowork-chat-context-c1","projectFolder":"r/c1","chats":[],"files":[
            {"name":"r/c1/Text/a.txt","attachment":{"id":"x"},"source":"r/c1"},
            {"name":"b.txt","attachment":{"id":"y"}}]},
        {"id":"p1","projectFolder":"r/p1","chats":[{"id":"c1"}],"files":[
            {"name":"r/p1/Text/a.txt","attachment":{"id":"z"},"source":"r/p1"}]}]}"#;

    impl Account {
        fn new() -> Account {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("users").join(USER);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(store::PROJECTS_FILE), PROJECTS).unwrap();
            let calls = std::cell::RefCell::default();
            Account {
                root,
                dav: Dav { dir, calls },
            }
        }

        fn put(&self, file: &str, text: impl AsRef<[u8]>) {
            std::fs::write(self.dav.dir.join(file), text).unwrap();
        }

        /// The status and the code of the answer.
        fn delete(&self, project: &str, path: &str) -> (u16, String) {
            let ctx = Ctx {
                data_dir: self.root.path(),
                user_id: USER,
                switch: server_store::RustProjects::owned(),
                now_ms: 1,
            };
            let body = format!(r#"{{"path":"{path}"}}"#);
            let r = delete(ctx, project, body.as_bytes(), false, &|step| {
                step(&Remote::Dav(&self.dav))
            });
            let code = match &r.body {
                crate::Body::Json(t) => p(t).get("code").as_str().unwrap_or("").to_owned(),
                crate::Body::Bytes { .. } => "bytes".to_owned(),
            };
            (r.status, code)
        }

        fn listed(&self, project: &str, path: &str) -> bool {
            let projects = store::read(&self.dav.dir).unwrap();
            let files = store::find(&projects, project).unwrap().get("files");
            matches!(files, JValue::Arr(f) if f.iter().any(|f| f.get("name").as_str() == Some(path)))
        }
    }

    const CHAT: &str = "cowork-chat-context-c1";
    const STORED: &str = "r/c1/Text/a.txt";

    #[test]
    fn a_chats_file_stays_while_a_stored_message_names_it_wherever_that_message_is() {
        let named = r#"{"role":"user","content":"q","files":["other.txt","a.txt","b.txt"]}"#;
        let history = |entries: &str| format!(r#"{{"history":[{{"role":"user"}},{entries}]}}"#);
        let answer = format!(
            r#"{{"role":"user","content":"q","answers":[{{"content":"x"}},{{"content":"y","branches":[{{"tail":[{named}]}}]}}]}}"#
        );
        let branch =
            r#"{"role":"user","branches":[{"content":"v","files":["a.txt","b.txt"],"tail":[]}]}"#;
        let tail = format!(
            r#"{{"role":"user","branches":[{{"content":"v","tail":[{{"role":"assistant"}},{named}]}}]}}"#
        );
        for (at, file, text) in [
            ("a message", "history-c1.json", history(named)),
            ("another answer", "history-c1.json", history(&answer)),
            ("a version", "history-c1.json", history(branch)),
            (
                "the chat after a version",
                "history-c1.json",
                history(&tail),
            ),
            (
                "the archive",
                "history-c1.archive.jsonl",
                format!("{{\"role\":\"user\"}}\n{named}\n"),
            ),
        ] {
            let a = Account::new();
            a.put("history-c1.json", r#"{"history":[]}"#);
            a.put(file, text);
            for path in [STORED, "b.txt"] {
                let got = a.delete(CHAT, path);
                assert_eq!(got, (409, "fileInMessage".into()), "{at}: {path}");
                assert!(a.listed(CHAT, path), "{at}: {path}");
            }
            assert!(a.dav.calls.borrow().is_empty(), "{at}: storage not asked");
        }
    }

    #[test]
    fn a_file_no_message_of_the_chat_names_goes_as_before() {
        let other = r#"{"history":[{"role":"user","content":"a.txt b.txt","files":["r/c1/Text/a.txt","A.txt","xb.txt"]}]}"#;
        for transcript in [None, Some(r#"{"history":[]}"#), Some(other)] {
            let a = Account::new();
            if let Some(text) = transcript {
                a.put("history-c1.json", text);
            }
            // Another chat's message has nothing to say here.
            a.put(
                "history-c2.json",
                r#"{"history":[{"role":"user","files":["a.txt","b.txt"]}]}"#,
            );
            for path in [STORED, "b.txt"] {
                assert_eq!(a.delete(CHAT, path), (200, String::new()), "{path}");
                assert!(!a.listed(CHAT, path), "{path}");
            }
            // The one in noevia alone asks no storage; the lock is not kept through the call.
            assert_eq!(*a.dav.calls.borrow(), [(STORED.to_owned(), true)]);
        }
    }

    #[test]
    fn a_chat_whose_messages_cannot_be_read_keeps_its_files() {
        for (file, bytes) in [
            ("history-c1.json", &b"{\"history\":[{\"role\""[..]),
            ("history-c1.json", b""),
            ("history-c1.json", b"{\"history\":{}}"),
            ("history-c1.json", b"{\"history\":[{\"content\":\"\xff\"}]}"),
        ] {
            let a = Account::new();
            a.put("history-c1.json", r#"{"history":[]}"#);
            a.put(file, bytes);
            for path in [STORED, "b.txt"] {
                let got = a.delete(CHAT, path);
                assert_eq!(got, (409, "messagesUnreadable".into()), "{file}: {path}");
                assert!(a.listed(CHAT, path), "{file}: {path}");
            }
            assert!(a.dav.calls.borrow().is_empty(), "{file}");
        }
        for file in ["history-c1.json", "history-c1.archive.jsonl"] {
            let a = Account::new();
            std::fs::create_dir(a.dav.dir.join(file)).unwrap();
            let got = a.delete(CHAT, "b.txt");
            assert_eq!(got, (409, "messagesUnreadable".into()), "{file}");
            assert!(a.listed(CHAT, "b.txt"), "{file}");
        }
    }

    /// A power failure cut a line of the archive short, here inside a character.
    #[test]
    fn a_torn_line_of_the_archive_keeps_no_file_and_hides_none() {
        let a = Account::new();
        let torn =
            b"{\"role\":\"user\",\"content\":\"\xc3\n{\"role\":\"user\",\"files\":[\"a.txt\"]}\n";
        a.put("history-c1.archive.jsonl", torn);
        assert_eq!(a.delete(CHAT, "b.txt"), (200, String::new()));
        assert_eq!(a.delete(CHAT, STORED), (409, "fileInMessage".into()));
        assert!(!a.listed(CHAT, "b.txt") && a.listed(CHAT, STORED));
    }

    /// A PDF too large to keep is stored smaller, under another name; the message has the one it was sent under.
    #[test]
    fn a_file_stored_under_another_name_is_found_by_the_name_it_was_sent_under() {
        let sent = |name: &str| {
            let a = Account::new();
            a.put(
                store::PROJECTS_FILE,
                r#"{"projects":[{"id":"cowork-chat-context-c1","projectFolder":"r/c1","chats":[],"files":[
                    {"name":"r/c1/Documents/plan.compressed.pdf","attachment":{"id":"x","reduction":{"originalName":"plan.pdf"}},"source":"r/c1"},
                    {"name":"notes.extracted.txt","attachment":{"id":"y","reduction":{"originalName":"notes.pdf"}}}]}]}"#,
            );
            a.put(
                "history-c1.json",
                format!(r#"{{"history":[{{"role":"user","files":["{name}"]}}]}}"#),
            );
            ["r/c1/Documents/plan.compressed.pdf", "notes.extracted.txt"]
                .map(|path| (a.delete(CHAT, path).0, a.listed(CHAT, path)))
        };
        let (kept, gone) = ((409, true), (200, false));
        assert_eq!(sent("plan.pdf"), [kept, gone], "each by its own");
        assert_eq!(sent("notes.pdf"), [gone, kept]);
        assert_eq!(sent("plan.compressed.pdf"), [kept, gone]);
        assert_eq!(sent("other.pdf"), [gone, gone]);
    }

    #[test]
    fn a_projects_file_is_not_asked_about_and_a_save_under_way_is_waited_for() {
        let a = Account::new();
        a.put(
            "history-c1.json",
            r#"{"history":[{"role":"user","files":["a.txt"]}]}"#,
        );
        assert_eq!(a.delete("p1", "r/p1/Text/a.txt"), (200, String::new()));
        assert!(!a.listed("p1", "r/p1/Text/a.txt"));

        // A save that has begun and names the file is seen.
        let a = Account::new();
        let held = crate::transcript::lock_user(&a.dav.dir).unwrap();
        std::thread::scope(|s| {
            let dir = a.dav.dir.clone();
            s.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                std::fs::write(
                    dir.join("history-c1.json"),
                    r#"{"history":[{"role":"user","files":["b.txt"]}]}"#,
                )
                .unwrap();
                drop(held);
            });
            assert_eq!(a.delete(CHAT, "b.txt"), (409, "fileInMessage".into()));
        });
        assert!(a.listed(CHAT, "b.txt"));
    }

    /// No save gets in between the look and the delete of a file kept in noevia alone.
    #[test]
    fn the_lock_is_kept_until_a_file_in_noevia_alone_has_left_the_list() {
        let a = Account::new();
        let lock = a.dav.dir.join(crate::transcript::LOCK_NAME);
        // The record is as the server keeps it after this, so the next delete writes nothing before it looks.
        assert_eq!(a.delete(CHAT, STORED).0, 200);
        // Whoever writes the list now makes the delete wait right before its first write.
        let list = crate::lock::acquire(&a.dav.dir.join(store::PROJECTS_FILE)).unwrap();
        std::thread::scope(|s| {
            let deleting = s.spawn(|| {
                let ctx = Ctx {
                    data_dir: a.root.path(),
                    user_id: USER,
                    switch: server_store::RustProjects::owned(),
                    now_ms: 1,
                };
                delete(ctx, CHAT, br#"{"path":"b.txt"}"#, false, &|_| ()).status
            });
            // Taken without a break for 300 ms, not only in passing.
            let start = std::time::Instant::now();
            let mut busy = 0;
            while busy < 30 && start.elapsed().as_millis() < 2_000 {
                let clock = std::cell::Cell::new(0);
                let free =
                    crate::lock::acquire_with(&lock, &|| clock.replace(i64::MAX), &|_| ()).is_ok();
                busy = if free { 0 } else { busy + 1 };
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            drop(list);
            assert_eq!(busy, 30, "kept while the delete waits for the list");
            assert_eq!(deleting.join().unwrap(), 200);
        });
        assert!(!a.listed(CHAT, "b.txt"));
        drop(crate::transcript::lock_user(&a.dav.dir).unwrap());
    }
}
