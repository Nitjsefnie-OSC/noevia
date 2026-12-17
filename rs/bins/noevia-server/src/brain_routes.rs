//! `GET /api/brain/status` and `GET /api/brain/activity`: the status line and the live activity of the
//! "Brain (Logseq graph)" page (noevia#3488).
//!
//! Activity is an in-memory feed of what chat reads from and writes to the account's graph: page names and
//! how they relate, a timestamp, never page text. The last [`MAX_EVENTS`] of this process per account;
//! `?since=<seq>` returns only newer ones, `next` is the value to ask with next.
//!
//! Any signed-in account reads its own graph's state: whether the feature is on, the graph's folder
//! name (relative to the account's workspace, never an absolute path), how many pages and journal days
//! it holds and when a file in it last changed. Read-only: nothing is created, and a missing folder is
//! `exists: false`. The scan is bounded ([`MAX_ENTRIES`] per folder) and runs off the async runtime.

use crate::{chat_graph, identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use chat_graph_writer::changes::{apply_change, ChangeAction, ChangeError, MemoryChange};
use chat_graph_writer::memory::{
    load_graph, resolve, Item as MemItem, LoadConfig, MemoryError, MemoryView, Status, ALL_KINDS,
};
use chat_graph_writer::root::{Brain, Place};
use chat_graph_writer::scope::Target;
use chat_graph_writer::ReadLimits;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

pub const STATUS: &str = "/api/brain/status";
pub const ACTIVITY: &str = "/api/brain/activity";
/// The account's graph as the seven memory kinds with provenance: administrator-only, behind
/// [`VIEWS_SWITCH`] (404 while off).
pub const VIEWS: &str = "/api/brain/views";
/// The strict-boolean env switch of [`VIEWS`] (default off).
pub const VIEWS_SWITCH: &str = "NOEVIA_BRAIN_VIEWS_V1";
/// `POST`: an administrator marks an item superseded or deleted (or takes that back), with a reason; the change is
/// written to the graph's overlay page. Same switch, same administrator rule as [`VIEWS`].
pub const VIEWS_CHANGE: &str = "/api/brain/views/change";
pub const PATHS: [&str; 4] = [STATUS, ACTIVITY, VIEWS, VIEWS_CHANGE];
/// One page by name (`/api/brain/pages/<name>`, a namespace's `/` stays a path separator, each segment
/// percent-encoded). The route row takes any suffix, which the route patterns cannot express (like the storage
/// browse): routes.rs decides it before the generic table.
pub const PAGES: &str = "/api/brain/pages";
pub const PAGES_ROUTE: &str = "/api/brain/pages{*?}";
/// Longest page name taken (bytes, decoded).
const MAX_NAME_BYTES: usize = 300;
/// Most markdown returned (bytes); more is cut at a character boundary and `truncated` says so.
const MAX_MARKDOWN: usize = 64 * 1024;
/// Most names listed under `links` and under `backlinks`.
const MAX_LISTED: usize = 200;

/// Whether `path` is the pages route or below it.
pub fn is_pages(path: &str) -> bool {
    path == PAGES
        || path
            .strip_prefix(PAGES)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// One path segment, percent-decoded; `None` for bad encoding, bad UTF-8, an empty segment, `.` or `..`, a
/// backslash, a NUL or any control character.
fn decode_segment(seg: &str) -> Option<String> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        if c == b'%' {
            let h = hex(*bytes.get(i + 1)?)?;
            let l = hex(*bytes.get(i + 2)?)?;
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    let s = String::from_utf8(out).ok()?;
    let bad = s.is_empty()
        || s == "."
        || s == ".."
        || s.contains(['/', '\\'])
        || s.chars().any(char::is_control);
    (!bad).then_some(s)
}

/// The page name a pages path asks for: the segments after the route, decoded and joined with `/`.
pub fn page_name(path: &str) -> Option<String> {
    let rest = path.strip_prefix(PAGES)?.strip_prefix('/')?;
    let mut parts = Vec::new();
    for seg in rest.split('/') {
        parts.push(decode_segment(seg)?);
    }
    let name = parts.join("/");
    (name.len() <= MAX_NAME_BYTES).then_some(name)
}

/// What one page read found.
#[derive(Debug, PartialEq, Eq)]
pub struct PageView {
    pub name: String,
    pub markdown: String,
    pub links: Vec<String>,
    pub backlinks: Vec<String>,
    pub truncated: bool,
}

/// Reads one page of the graph below `user_dir`, with its links and backlinks (names only). `None`: no graph or
/// no such page.
pub fn read_page(user_dir: &Path, name: &str, now_ms: i64) -> Option<PageView> {
    use chat_graph_writer::root::{Brain, Place};
    use chat_graph_writer::{ReadLimits, Relation, Target};
    let reader = Brain::new(chat_graph::graph_root(user_dir))
        .reader(&Place::Legacy)
        .ok()?;
    let limits = ReadLimits {
        max_pages: 100,
        max_page_bytes: 32 * 1024,
        max_total_bytes: 256 * 1024,
        ..ReadLimits::default()
    };
    let ctx = reader
        .read_context(
            &Target::Page {
                name: name.to_owned(),
            },
            now_ms,
            &limits,
        )
        .ok()?;
    let cur = ctx.pages.iter().find(|p| p.relation == Relation::Current)?;
    let mut markdown = String::new();
    for block in cur.user_blocks.iter().chain(&cur.noevia_blocks) {
        markdown.push_str("- ");
        markdown.push_str(block);
        markdown.push('\n');
    }
    let mut truncated = cur.truncated;
    if markdown.len() > MAX_MARKDOWN {
        let mut end = MAX_MARKDOWN;
        while !markdown.is_char_boundary(end) {
            end -= 1;
        }
        markdown.truncate(end);
        truncated = true;
    }
    let names = |rel: Relation| -> Vec<String> {
        ctx.pages
            .iter()
            .filter(|p| p.relation == rel)
            .take(MAX_LISTED)
            .map(|p| clip(&p.name))
            .collect()
    };
    Some(PageView {
        name: cur.name.clone(),
        markdown,
        links: names(Relation::Link),
        backlinks: names(Relation::Backlink),
        truncated,
    })
}
/// Most events kept per account.
pub const MAX_EVENTS: usize = 200;
/// Most accounts with a feed at once (a bound on memory; the oldest-seen account is dropped past it).
const MAX_ACCOUNTS: usize = 256;
/// Longest page name kept (characters).
const MAX_NAME: usize = 200;

/// One read or write of a page. `from` is the page the event hangs off (the chat's page): an edge
/// `from -> page`; absent for the chat's own page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub seq: u64,
    /// `read` or `write`.
    pub kind: &'static str,
    /// `current`, `link`, `backlink`, `journal` or `project`.
    pub relation: &'static str,
    pub page: String,
    pub from: Option<String>,
    pub at_ms: i64,
}

static SEQ: AtomicU64 = AtomicU64::new(0);
static LOG: LazyLock<Mutex<HashMap<PathBuf, VecDeque<Event>>>> = LazyLock::new(Mutex::default);

fn clip(name: &str) -> String {
    name.chars().take(MAX_NAME).collect()
}

/// Notes one page read or written for the account whose workspace is `user_dir`.
pub fn record(
    user_dir: &Path,
    kind: &'static str,
    relation: &'static str,
    page: &str,
    from: Option<&str>,
    at_ms: i64,
) {
    let Ok(mut log) = LOG.lock() else { return };
    if log.len() >= MAX_ACCOUNTS && !log.contains_key(user_dir) {
        let drop_key = log
            .iter()
            .min_by_key(|(_, q)| q.back().map_or(0, |e| e.seq))
            .map(|(k, _)| k.clone());
        if let Some(k) = drop_key {
            log.remove(&k);
        }
    }
    let q = log.entry(user_dir.to_path_buf()).or_default();
    if q.len() >= MAX_EVENTS {
        q.pop_front();
    }
    q.push_back(Event {
        seq: SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        kind,
        relation,
        page: clip(page),
        from: from.map(clip),
        at_ms,
    });
}

/// The account's events with a sequence above `since`, oldest first, and the sequence to ask with next.
pub fn events_since(user_dir: &Path, since: u64) -> (Vec<Event>, u64) {
    let Ok(log) = LOG.lock() else {
        return (Vec::new(), since);
    };
    let events: Vec<Event> = log
        .get(user_dir)
        .map(|q| q.iter().filter(|e| e.seq > since).cloned().collect())
        .unwrap_or_default();
    let next = events.last().map_or(since, |e| e.seq);
    (events, next)
}
/// Most directory entries looked at per folder: a bound on the work, not a limit on the graph.
pub const MAX_ENTRIES: usize = 20_000;

/// What a scan of one graph folder found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub pages: usize,
    pub journals: usize,
    /// Milliseconds since the epoch of the newest change, if any file was seen.
    pub last_write_ms: Option<i64>,
    /// The scan stopped at [`MAX_ENTRIES`] in some folder: the counts are lower bounds.
    pub truncated: bool,
}

/// A real directory: a symlink is not followed (the writer and the reader refuse one too).
fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn scan_folder(dir: &Path, newest: &mut Option<i64>) -> (usize, bool) {
    if !is_real_dir(dir) {
        return (0, false);
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (0, false);
    };
    let mut count = 0;
    for (seen, entry) in rd.flatten().enumerate() {
        if seen >= MAX_ENTRIES {
            return (count, true);
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        count += 1;
        let ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_millis()).ok());
        if let Some(ms) = ms {
            if newest.is_none_or(|n| ms > n) {
                *newest = Some(ms);
            }
        }
    }
    (count, false)
}

/// Scans a graph root (`pages/` and `journals/`).
pub fn scan(root: &Path) -> Scan {
    let mut newest = None;
    let (pages, t1) = scan_folder(&root.join("pages"), &mut newest);
    let (journals, t2) = scan_folder(&root.join("journals"), &mut newest);
    Scan {
        pages,
        journals,
        last_write_ms: newest,
        truncated: t1 || t2,
    }
}

/// Most items one views answer lists, and the default.
const VIEWS_MAX_LIMIT: usize = 1000;
const VIEWS_DEFAULT_LIMIT: usize = 200;
/// Most pages (and, separately, journals) one views answer reads.
const VIEWS_MAX_PAGES: usize = 300;

fn scope_json(t: &Target) -> serde_json::Value {
    match t {
        Target::Global => json!({"kind": "global"}),
        Target::Project(p) => json!({"kind": "project", "id": p}),
        Target::Chat(c) => json!({"kind": "chat", "id": c}),
    }
}

/// The graph root a views request names: `scope` (`global`, `legacy`, `project`) and the project id. Without a
/// scope the v2 global scope is used when its folder exists, else the v1 flat graph. The Diary's extras are
/// never a Brain scope.
fn pick_place<'a>(
    root: &Path,
    scope: Option<&str>,
    project: Option<&'a str>,
) -> Result<(Place<'a>, Target, &'static str), (StatusCode, &'static str)> {
    let bad = |m: &'static str| (StatusCode::BAD_REQUEST, m);
    if let Some(p) = project {
        let ok = p.len() <= 128
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(bad("bad project id"));
        }
        // The Diary's extras are Diary, never Brain.
        if p.eq_ignore_ascii_case(chat_graph_writer::scope::DIARY_EXTRAS) {
            return Err((StatusCode::NOT_FOUND, "not found"));
        }
    }
    Ok(match (scope, project) {
        (Some("project"), Some(p)) | (None, Some(p)) => (
            Place::Project { id: p, name: "" },
            Target::Project(p.to_owned()),
            "project",
        ),
        (Some("project"), None) => return Err(bad("project needs an id")),
        (Some("global"), _) => (Place::Global, Target::Global, "global"),
        (Some("legacy"), _) => (Place::Legacy, Target::Global, "legacy"),
        (None | Some(""), None) => {
            if is_real_dir(&root.join("global")) {
                (Place::Global, Target::Global, "global")
            } else {
                (Place::Legacy, Target::Global, "legacy")
            }
        }
        _ => return Err(bad("unknown scope")),
    })
}

const OVERLAY_UNREADABLE: (StatusCode, &str) = (
    StatusCode::SERVICE_UNAVAILABLE,
    "the memory changes page cannot be read",
);

type LoadedView = (MemoryView, usize, bool);
type ViewError = (StatusCode, &'static str);

/// Load an account's graph root into a view (the items as the views endpoint lists them). `None`: no graph.
/// `Some(Err(_))`: the overlay of changes is there but cannot be read whole, so nothing may be shown as active.
fn load_view(
    brain: &Brain,
    place: &Place<'_>,
    owner: &str,
    scope: Target,
) -> Option<Result<LoadedView, ViewError>> {
    let reader = brain.reader(place).ok()?;
    let cfg = LoadConfig {
        owner,
        scope,
        current_chat: None,
        max_item_chars: 2000,
    };
    let loaded = load_graph(&reader, &cfg, &ReadLimits::default(), VIEWS_MAX_PAGES);
    if loaded.overlay_unreadable {
        return Some(Err(OVERLAY_UNREADABLE));
    }
    let mut view = MemoryView::new();
    for i in loaded.items {
        let _ = view.insert(i);
    }
    Some(Ok((view, loaded.skipped, loaded.truncated)))
}

fn note_json(i: &MemItem) -> serde_json::Value {
    match &i.note {
        Some(n) => json!({"action": n.action, "reason": n.reason, "by": n.by, "atMs": n.at_ms}),
        None => serde_json::Value::Null,
    }
}

const CHANGE_MAX_BODY: usize = 8 * 1024;

/// `POST /api/brain/views/change` body: `{"id", "action": "supersede"|"delete"|"undo", "reason", "of"?, "replacedBy"?,
/// "scope"?, "project"?}`. `of` names what an undo takes back (`supersede` or `delete`). The author recorded is the
/// session's account, never a field of the body.
fn change(
    user_dir: &Path,
    owner: &str,
    body: &[u8],
    now_ms: i64,
) -> Result<serde_json::Value, (StatusCode, &'static str)> {
    let bad = |m: &'static str| (StatusCode::BAD_REQUEST, m);
    let v: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| bad("body must be JSON"))?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str());
    let id = text("id")
        .filter(|s| !s.is_empty() && s.len() <= 200)
        .ok_or_else(|| bad("id required"))?;
    let reason = text("reason").unwrap_or("").trim();
    let action = text("action").unwrap_or("");
    let project = text("project").filter(|p| !p.is_empty());
    let root = chat_graph::graph_root(user_dir);
    let brain = Brain::new(&root);
    let (place, scope, scope_name) = pick_place(&root, text("scope"), project)?;
    let notfound = (StatusCode::NOT_FOUND, "not found");
    // Nothing is created for a graph or an item that is not there.
    let (mut view, _, _) = load_view(&brain, &place, owner, scope.clone()).ok_or(notfound)??;
    let item_before = view.get(owner, id).ok_or(notfound)?.clone();
    let writer = brain
        .writer(&place)
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "graph unavailable"))?;
    let kind = |s: &str| match s {
        "supersede" => Some(ChangeAction::Superseded),
        "delete" => Some(ChangeAction::Deleted),
        _ => None,
    };
    match action {
        "supersede" | "delete" => {
            if reason.is_empty() {
                return Err(bad("reason required"));
            }
            let mc = MemoryChange {
                target: id.to_owned(),
                action: kind(action).ok_or_else(|| bad("unknown action"))?,
                reason: reason.to_owned(),
                by: owner.to_owned(),
                at_ms: now_ms,
                replaced_by: text("replacedBy")
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned),
            };
            apply_change(&writer, &mut view, owner, &mc).map_err(|e| match e {
                ChangeError::View(MemoryError::NotFound) => notfound,
                ChangeError::View(MemoryError::NotActive) => (
                    StatusCode::CONFLICT,
                    "item is already superseded or deleted",
                ),
                ChangeError::Graph(chat_graph_writer::GraphError::InvalidChange) => {
                    bad("change needs an id and a reason")
                }
                ChangeError::Graph(chat_graph_writer::GraphError::ChangeLogFull) => (
                    StatusCode::INSUFFICIENT_STORAGE,
                    "the memory changes page is full; the change was not recorded",
                ),
                _ => (StatusCode::INTERNAL_SERVER_ERROR, "change not written"),
            })?;
        }
        "undo" => {
            let of = text("of")
                .and_then(kind)
                .ok_or_else(|| bad("undo needs of: supersede or delete"))?;
            if item_before.note.as_ref().map(|n| n.action.as_str()) != Some(of.as_str()) {
                return Err((StatusCode::CONFLICT, "no such change to undo"));
            }
            writer
                .undo_memory_change(id, of)
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "change not undone"))?;
        }
        _ => return Err(bad("action must be supersede, delete or undo")),
    }
    // Answer from a fresh read: what the graph says now, not what this request believes. A change that the next
    // load does not show is never answered as done.
    let (fresh, _, _) = load_view(&brain, &place, owner, scope).ok_or(notfound)??;
    let it = fresh.get(owner, id).ok_or(notfound)?;
    let status = match &it.status {
        Status::Active => "active",
        Status::Superseded { .. } => "superseded",
        Status::Deleted { .. } => "deleted",
    };
    if let Some(refusal) = unfinished(
        action,
        status,
        item_before.note.as_ref().map(|n| n.action.as_str()),
        it.note.as_ref().map(|n| n.action.as_str()),
    ) {
        return Err(refusal);
    }
    Ok(
        json!({"ok": true, "id": it.id, "status": status, "change": note_json(it), "scope": scope_name}),
    )
}

/// `None` when the fresh read shows what the request asked for; else the refusal. A supersede is also done when a
/// delete is in force (a delete wins, and a racing tab may have recorded one). An undo is done when the item no
/// longer carries the change it undid. The answer never claims the graph was not changed: a block may be on the
/// page even though the item does not show it.
fn unfinished(
    action: &str,
    status: &str,
    note_before: Option<&str>,
    note_after: Option<&str>,
) -> Option<(StatusCode, &'static str)> {
    let done = match action {
        "supersede" => matches!(status, "superseded" | "deleted"),
        "delete" => status == "deleted",
        _ => note_before != note_after,
    };
    if done {
        return None;
    }
    Some(if action == "undo" {
        (
            StatusCode::CONFLICT,
            "the item is still changed after the undo: another entry on the page (one this page does not own) holds it",
        )
    } else {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "the change is not visible after a reload; check the item before trying again",
        )
    })
}

/// `GET /api/brain/views?scope=global|legacy|project&project=<id>&kind=<kind>&limit=<n>`: the account's own
/// graph through the existing reader, as memory items. Without `scope` the v2 global scope is read when its
/// folder exists, else the v1 flat graph. Errors are `(status, message)`.
fn views(
    user_dir: &Path,
    owner: &str,
    query: Option<&str>,
    now_ms: i64,
) -> Result<serde_json::Value, (StatusCode, &'static str)> {
    let param = |k: &str| {
        query
            .into_iter()
            .flat_map(|q| q.split('&'))
            .find_map(|kv| kv.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
    };
    let bad = |m: &'static str| (StatusCode::BAD_REQUEST, m);
    let kind = match param("kind") {
        None | Some("") => None,
        Some(k) => Some(
            ALL_KINDS
                .into_iter()
                .find(|c| c.as_str() == k)
                .ok_or_else(|| bad("unknown kind"))?,
        ),
    };
    let limit = match param("limit") {
        None | Some("") => VIEWS_DEFAULT_LIMIT,
        Some(n) => n
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=VIEWS_MAX_LIMIT).contains(n))
            .ok_or_else(|| bad("limit must be 1 to 1000"))?,
    };
    let project = param("project").filter(|p| !p.is_empty());
    let root = chat_graph::graph_root(user_dir);
    let brain = Brain::new(&root);
    let (place, scope, scope_name) = pick_place(&root, param("scope"), project)?;
    let mut view = MemoryView::new();
    let (mut skipped, mut truncated, exists) = (0, false, brain.reader(&place).is_ok());
    if let Ok(reader) = brain.reader(&place) {
        let cfg = LoadConfig {
            owner,
            scope,
            current_chat: None,
            max_item_chars: 2000,
        };
        let loaded = load_graph(&reader, &cfg, &ReadLimits::default(), VIEWS_MAX_PAGES);
        if loaded.overlay_unreadable {
            return Err(OVERLAY_UNREADABLE);
        }
        skipped = loaded.skipped;
        truncated = loaded.truncated;
        for i in loaded.items {
            let _ = view.insert(i);
        }
    }
    let all = view.items(owner);
    let winners: std::collections::HashSet<&str> =
        resolve(all.iter().copied().filter(|i| i.live(now_ms)))
            .into_iter()
            .map(|i| i.id.as_str())
            .collect();
    let mut shown: Vec<(&MemItem, bool)> = all
        .iter()
        .copied()
        .filter(|i| kind.is_none_or(|k| i.kind == k))
        .map(|i| (i, winners.contains(i.id.as_str())))
        .collect();
    shown.sort_by(|(a, ac), (b, bc)| {
        bc.cmp(ac)
            .then(b.prov.at_ms.cmp(&a.prov.at_ms))
            .then(a.id.cmp(&b.id))
    });
    let total = shown.len();
    let mut counts = serde_json::Map::new();
    for k in ALL_KINDS {
        let n = shown.iter().filter(|(i, cur)| *cur && i.kind == k).count();
        counts.insert(k.as_str().to_owned(), json!(n));
    }
    let items: Vec<_> = shown
        .iter()
        .take(limit)
        .map(|(i, current)| {
            let (status, by) = match &i.status {
                Status::Active => ("active", None),
                Status::Superseded { by } => ("superseded", Some(by.as_str())),
                Status::Deleted { .. } => ("deleted", None),
            };
            json!({
                "id": i.id,
                "kind": i.kind.as_str(),
                "subject": i.subject,
                "text": i.text,
                "status": status,
                "supersededBy": by,
                "current": current,
                "expiresAtMs": i.expires_at_ms,
                "pinned": i.pinned,
                "change": note_json(i),
                "provenance": {
                    "source": i.prov.source.as_str(),
                    "atMs": (i.prov.at_ms > 0).then_some(i.prov.at_ms),
                    "scope": scope_json(&i.prov.scope),
                    "owner": i.prov.owner,
                },
            })
        })
        .collect();
    Ok(json!({
        "scope": scope_name,
        "exists": exists,
        "counts": counts,
        "total": total,
        "items": items,
        "skipped": skipped,
        "truncated": truncated,
        "textIs": "untrusted",
    }))
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let is_activity = path == ACTIVITY;
    let is_change = path == VIEWS_CHANGE;
    let is_views = path == VIEWS || is_change;
    let page_path = is_pages(&path).then(|| path.clone());
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let id =
        match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &path, now)).await {
            Ok(Ok(id)) => id,
            Ok(Err(rejection)) => return rejection.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };
    if is_views && !app.config.brain_views_v1 {
        return reply::error(StatusCode::NOT_FOUND, "not found", true);
    }
    let wanted = if is_change { Method::POST } else { Method::GET };
    if parts.method != wanted {
        return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true);
    }
    if is_views && id.user.role != server_auth::Role::Admin {
        return reply::error(StatusCode::FORBIDDEN, "Administrator required", true);
    }
    let Some(data_dir) = app.config.data_dir.clone() else {
        return reply::error(StatusCode::NOT_FOUND, "not found", true);
    };
    let Ok(user_dir) = server_projects::store::user_dir(&data_dir, &id.user.id) else {
        return reply::error(StatusCode::NOT_FOUND, "not found", true);
    };
    if is_change {
        let Ok(read) = crate::account_routes::read_body(body, CHANGE_MAX_BODY).await else {
            return reply::error(StatusCode::BAD_REQUEST, "unreadable body", true);
        };
        if read.over {
            return reply::error(StatusCode::PAYLOAD_TOO_LARGE, "body too large", true);
        }
        let (owner, now) = (id.user.id.clone(), identity::now_ms());
        return match tokio::task::spawn_blocking(move || {
            change(&user_dir, &owner, &read.bytes, now)
        })
        .await
        {
            Ok(Ok(body)) => reply::json_text(StatusCode::OK, body.to_string(), true),
            Ok(Err((status, message))) => reply::error(status, message, true),
            Err(_) => reply::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "change unavailable",
                true,
            ),
        };
    }
    if is_views {
        // The account comes from the session alone: no parameter can name another account's folder.
        let (owner, query) = (id.user.id.clone(), parts.uri.query().map(str::to_owned));
        let now = identity::now_ms();
        return match tokio::task::spawn_blocking(move || {
            views(&user_dir, &owner, query.as_deref(), now)
        })
        .await
        {
            Ok(Ok(body)) => reply::json_text(StatusCode::OK, body.to_string(), true),
            Ok(Err((status, message))) => reply::error(status, message, true),
            Err(_) => reply::error(StatusCode::INTERNAL_SERVER_ERROR, "views unavailable", true),
        };
    }
    if let Some(p) = page_path {
        let Some(name) = page_name(&p) else {
            return reply::error(StatusCode::BAD_REQUEST, "bad page name", true);
        };
        let now = identity::now_ms();
        let found = tokio::task::spawn_blocking(move || read_page(&user_dir, &name, now)).await;
        return match found {
            Ok(Some(v)) => reply::json_text(
                StatusCode::OK,
                json!({"name": v.name, "markdown": v.markdown, "links": v.links,
                    "backlinks": v.backlinks, "truncated": v.truncated})
                .to_string(),
                true,
            ),
            Ok(None) => reply::error(StatusCode::NOT_FOUND, "no such page", true),
            Err(_) => reply::error(StatusCode::INTERNAL_SERVER_ERROR, "page unavailable", true),
        };
    }
    if is_activity {
        let since = parts
            .uri
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("since=")))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let (events, next) = events_since(&user_dir, since);
        let list: Vec<_> = events
            .iter()
            .map(|e| {
                json!({"seq": e.seq, "kind": e.kind, "relation": e.relation,
                    "page": e.page, "from": e.from, "atMs": e.at_ms})
            })
            .collect();
        let body = json!({"enabled": chat_graph::enabled(app), "events": list, "next": next});
        return reply::json_text(StatusCode::OK, body.to_string(), true);
    }
    let enabled = chat_graph::enabled(app);
    let root = chat_graph::graph_root(&user_dir);
    let found = tokio::task::spawn_blocking(move || {
        let exists = is_real_dir(&root);
        (exists, if exists { scan(&root) } else { Scan::default() })
    })
    .await;
    let Ok((exists, s)) = found else {
        return reply::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "status unavailable",
            true,
        );
    };
    let body = json!({
        "enabled": enabled,
        "folder": chat_graph::FOLDER,
        "exists": exists,
        "pages": s.pages,
        "journals": s.journals,
        "lastWriteMs": s.last_write_ms,
        "truncated": s.truncated,
    });
    reply::json_text(StatusCode::OK, body.to_string(), true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_folder_scans_empty_and_md_files_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(scan(&dir.path().join("none")), Scan::default());
        std::fs::create_dir_all(dir.path().join("pages")).unwrap();
        std::fs::create_dir_all(dir.path().join("journals")).unwrap();
        std::fs::write(dir.path().join("pages/a.md"), "x").unwrap();
        std::fs::write(dir.path().join("pages/b.md"), "x").unwrap();
        std::fs::write(dir.path().join("pages/c.txt"), "x").unwrap();
        std::fs::write(dir.path().join("journals/2026_01_01.md"), "x").unwrap();
        let s = scan(dir.path());
        assert_eq!((s.pages, s.journals, s.truncated), (2, 1, false));
        assert!(s.last_write_ms.is_some());
    }

    #[test]
    fn page_names_decode_per_segment_and_refuse_traversal() {
        assert_eq!(
            page_name("/api/brain/pages/Garden").as_deref(),
            Some("Garden")
        );
        assert_eq!(
            page_name("/api/brain/pages/Plants/Tomato%20beds").as_deref(),
            Some("Plants/Tomato beds")
        );
        assert_eq!(
            page_name("/api/brain/pages/caf%C3%A9").as_deref(),
            Some("caf\u{e9}")
        );
        for bad in [
            "/api/brain/pages",
            "/api/brain/pages/",
            "/api/brain/pages/..",
            "/api/brain/pages/a/../b",
            "/api/brain/pages/a//b",
            "/api/brain/pages/%2e%2e",
            "/api/brain/pages/a%2Fb",
            "/api/brain/pages/a%5Cb",
            "/api/brain/pages/a%00b",
            "/api/brain/pages/%zz",
            "/api/brain/pages/%ff",
            "/api/brain/pages/%",
        ] {
            assert_eq!(page_name(bad), None, "{bad}");
        }
        assert_eq!(
            page_name(&format!("/api/brain/pages/{}", "x".repeat(301))),
            None
        );
        assert!(is_pages("/api/brain/pages") && is_pages("/api/brain/pages/a"));
        assert!(!is_pages("/api/brain/pagesx") && !is_pages("/api/brain/status"));
    }

    #[test]
    fn a_page_is_read_with_its_links_and_backlinks_and_a_missing_one_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path();
        assert_eq!(read_page(user, "Garden", 0), None);
        let root = chat_graph::graph_root(user);
        std::fs::create_dir_all(root.join("pages")).unwrap();
        std::fs::create_dir_all(root.join("journals")).unwrap();
        std::fs::write(root.join("pages/Garden.md"), "- Plant [[Tomatoes]] early\n").unwrap();
        std::fs::write(root.join("pages/Tomatoes.md"), "- Likes sun\n").unwrap();
        std::fs::write(root.join("pages/Notes.md"), "- See [[Garden]]\n").unwrap();
        let v = read_page(user, "garden", 0).unwrap();
        assert_eq!(v.name, "Garden");
        assert!(v.markdown.contains("Plant [[Tomatoes]] early"), "{v:?}");
        assert_eq!(v.links, ["Tomatoes"]);
        assert_eq!(v.backlinks, ["Notes"]);
        assert_eq!(read_page(user, "Nope", 0), None);
    }

    #[test]
    fn activity_is_per_account_ordered_bounded_and_resumable() {
        let (a, b) = (Path::new("/qa/brain-a"), Path::new("/qa/brain-b"));
        record(a, "read", "link", "Garden", Some("Chat one"), 5);
        record(b, "write", "current", "Other", None, 6);
        for i in 0..(MAX_EVENTS + 5) {
            record(a, "write", "current", &format!("P{i}"), None, 7);
        }
        let (all, next) = events_since(a, 0);
        assert_eq!(all.len(), MAX_EVENTS);
        assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
        assert!(all.iter().all(|e| e.page != "Other"));
        assert_eq!(events_since(a, next), (Vec::new(), next));
        record(a, "read", "journal", "2026-01-01", Some("P1"), 8);
        let (more, _) = events_since(a, next);
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].from.as_deref(), Some("P1"));
        let long = "x".repeat(MAX_NAME + 50);
        record(b, "read", "link", &long, None, 9);
        assert!(events_since(b, 0)
            .0
            .iter()
            .any(|e| e.page.len() == MAX_NAME));
    }
}

#[cfg(test)]
mod change_answer_tests {
    #![allow(clippy::unwrap_used)]
    use super::unfinished;
    use axum::http::StatusCode;

    #[test]
    fn a_change_the_reload_does_not_show_is_a_500_never_an_ok() {
        for (action, status) in [
            ("supersede", "active"),
            ("delete", "active"),
            ("delete", "superseded"),
        ] {
            let (code, msg) = unfinished(action, status, None, None).unwrap();
            assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR, "{action}/{status}");
            assert!(
                !msg.contains("was not applied"),
                "it may be on the page: {msg}"
            );
        }
        assert!(unfinished("delete", "deleted", None, Some("deleted")).is_none());
        assert!(unfinished("supersede", "superseded", None, Some("superseded")).is_none());
    }

    #[test]
    fn a_stronger_change_from_another_tab_still_counts_as_done_for_a_supersede() {
        assert!(unfinished("supersede", "deleted", None, Some("deleted")).is_none());
    }

    #[test]
    fn an_undo_that_left_the_item_changed_is_a_409() {
        let (code, _) = unfinished("undo", "deleted", Some("deleted"), Some("deleted")).unwrap();
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(unfinished("undo", "active", Some("deleted"), None).is_none());
        // Another change shows through once this one is gone: still a successful undo.
        assert!(unfinished("undo", "superseded", Some("deleted"), Some("superseded")).is_none());
    }
}
