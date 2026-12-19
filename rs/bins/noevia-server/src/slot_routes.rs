//! `/api/providers/slots` (plan `2026-12-03-9slot-autorouter.md` §1, 9-slot PR1): the instance's
//! nine abstract slots, who answers each, and their status. The single writer of
//! `<data_dir>/provider-slots.json`. Reached from `provider_routes::serve` before its
//! `/api/providers/{segment}` catch-all, so `slots` is never read as a provider id.
//!
//! - Every method answers `404 not found` while `aiProviders` is off, signed-out callers included.
//!   `aiSlots` (whether chat routing consumes slots, PR2) only sets `routingActive`.
//! - With the flag on, every method authenticates first (signed out: 401), then a wrong method is
//!   405. Only a signed-in browser session reaches the slots: identity.rs gives every native-client
//!   (device) token the member role whatever the account's, so a device token is refused for reads
//!   and writes alike, an administrator's included (noevia-rs#884 R3, the #877 rule).
//! - `GET /api/providers/slots` (signed in): an administrator gets every row with its policy and
//!   `problems[]`; a member gets who answers each slot and nothing about its configuration
//!   (`provider_slots::member_view`). Reads never write: an absent file reads as all seeded, and
//!   the seed (the configuring account's `auto-roles.json`, the decision and embedding settings) is
//!   computed per read and never persisted.
//! - `PUT /api/providers/slots`, `PUT /api/providers/slots/{slot}`, `DELETE` of either
//!   (administrators): CAS on the file's `generation`, validated, staged and fsynced, then renamed
//!   over the file under one per-instance mutex; a refusal writes nothing. A single-slot reset runs
//!   the whole-table rules a write runs (R1). Reset-all writes an empty set at the next generation
//!   rather than deleting the file, so the generation never goes back (R2). A file at the top of
//!   the range refuses every write, reset-all included, with `generation_exhausted` (R6, #892; the
//!   manual recovery is in the `provider_slots` crate docs). The next write sweeps staged files
//!   another process left behind over a minute ago (R7, #892 R5).
//! - `GET /api/providers/slots/status` (signed in): each slot's state from configuration and the
//!   engine facts already cached in this process. It never probes the engine or a provider.
//!
//! Provider facts are the requesting account's own, read through `provider_routes::view` with no
//! keys opened, and each row's last `/api/providers/status` catalogue from the status cache. A slot
//! bound to a row private to one account serves only that account (R4,
//! `provider_slots::effective_slot_for`). The seed is the requesting administrator's, or for a
//! member the instance owner's (the first administrator).

use crate::provider_routes::{self, ViewRow};
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use js_json::JValue;
use provider_slots::{self as ps, Facts, ProviderFact, Seeds, SlotError, Stored};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const LIST: &str = "/api/providers/slots";
pub const STATUS: &str = "/api/providers/slots/status";
pub const ONE: &str = "/api/providers/slots/{slot}";
const PREFIX: &str = "/api/providers/slots/";
const EMBEDDING_CONFIG: &str = "embedding-config.json";
const DAMAGED: &str = "provider-slots.json is damaged; nothing was changed.";

/// Whether `path` is one of this module's (checked before the provider registry's catch-all).
pub fn owns(path: &str) -> bool {
    path == LIST || path.starts_with(PREFIX)
}

/// The per-instance commit mutex: one read-validate-stage-rename at a time.
#[derive(Default)]
pub struct Writer(std::sync::Mutex<()>);

enum Target {
    Collection,
    Status,
    One(String),
}

fn answer(status: u16, body: &serde_json::Value) -> Response<Body> {
    reply::json(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        body,
        true,
    )
}

fn error(status: u16, message: &str) -> Response<Body> {
    answer(status, &serde_json::json!({ "error": message }))
}

fn refused(e: &SlotError) -> Response<Body> {
    answer(e.status, &e.to_json())
}

fn damaged() -> Response<Body> {
    answer(
        500,
        &serde_json::json!({ "error": DAMAGED, "code": "slots_damaged" }),
    )
}

fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut res = error(405, "Method not allowed");
    res.headers_mut()
        .insert(axum::http::header::ALLOW, HeaderValue::from_static(allow));
    res
}

/// The query's value for `key` (these keys need no percent-decoding).
fn query<'a>(q: Option<&'a str>, key: &str) -> Option<&'a str> {
    q?.split('&')
        .map(|kv| kv.split_once('=').unwrap_or((kv, "")))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

pub async fn serve(
    app: &Arc<App>,
    _conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    if !app.config.ai_providers {
        return error(404, "not found");
    }
    let target = if path == LIST {
        Target::Collection
    } else if path == STATUS {
        Target::Status
    } else {
        match path.strip_prefix(PREFIX) {
            Some(seg) if !seg.is_empty() && !seg.contains('/') => Target::One(seg.to_owned()),
            _ => return error(404, "not found"),
        }
    };
    let method = req.method().clone();
    let Some(data_dir) = app.config.data_dir.clone() else {
        return identity::Rejection::Unavailable.into_response();
    };
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if id.is_device() {
        return identity::Rejection::Refused(server_auth::Refusal::BrowserOnly).into_response();
    }
    let allowed = match target {
        Target::Collection => [Method::GET, Method::PUT, Method::DELETE].contains(&method),
        Target::Status => method == Method::GET,
        Target::One(_) => [Method::PUT, Method::DELETE].contains(&method),
    };
    if !allowed {
        return method_not_allowed(match target {
            Target::Collection => "GET, PUT, DELETE",
            Target::Status => "GET",
            Target::One(_) => "PUT, DELETE",
        });
    }
    let who = Who {
        user: id.user.id.clone(),
        admin: id.user.role == server_auth::Role::Admin,
    };
    let q = parts.uri.query().map(str::to_owned);
    if method != Method::GET && !who.admin {
        return error(403, "administrator required");
    }
    match (target, method) {
        (Target::Collection, Method::GET) => read(app, data_dir, who, false).await,
        (Target::Status, _) => read(app, data_dir, who, true).await,
        (target, Method::PUT) => {
            let bytes = match http_body_util::Limited::new(body, ps::BODY_LIMIT)
                .collect()
                .await
            {
                Ok(c) => c.to_bytes(),
                Err(e) if e.is::<http_body_util::LengthLimitError>() => {
                    return refused(&SlotError::too_large())
                }
                Err(_) => return refused(&SlotError::invalid_body("invalid JSON")),
            };
            let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                return refused(&SlotError::invalid_body("invalid JSON"));
            };
            let parsed = match &target {
                Target::One(slot) => ps::parse_single(slot, &doc),
                _ => ps::parse_collection(&doc),
            };
            let write = match parsed {
                Ok(w) => w,
                Err(e) => return refused(&e),
            };
            let force = query(q.as_deref(), "force") == Some("1");
            commit(app, data_dir, who, Change::Put(write, force)).await
        }
        (target, _) => {
            let Some(generation) = query(q.as_deref(), "generation").and_then(|g| g.parse().ok())
            else {
                return refused(&SlotError::generation_required());
            };
            let change = match target {
                Target::One(slot) => match ps::Slot::parse(&slot) {
                    Some(slot) => Change::Reset(generation, slot),
                    None => return refused(&SlotError::unknown_slot(&slot)),
                },
                _ if query(q.as_deref(), "confirm") == Some("all") => Change::ResetAll(generation),
                _ => return refused(&SlotError::confirm_required()),
            };
            commit(app, data_dir, who, change).await
        }
    }
}

struct Who {
    user: String,
    admin: bool,
}

/// What reads and writes work from.
struct Context {
    stored: Stored,
    seeds: Seeds,
    facts: Facts,
}

enum Change {
    Put(ps::Write, bool),
    Reset(u64, ps::Slot),
    ResetAll(u64),
}

async fn read(app: &Arc<App>, data_dir: PathBuf, who: Who, status: bool) -> Response<Body> {
    let app2 = Arc::clone(app);
    let work = tokio::task::spawn_blocking(move || {
        let ctx = context(&app2, &data_dir, &who)?;
        let rows = ps::rows(&ctx.stored.slots, &ctx.seeds);
        Ok::<_, ()>(if status {
            let now = u64::try_from(identity::now_ms()).unwrap_or(0);
            ps::status_view(&rows, &ctx.facts, now, who.admin)
        } else if who.admin {
            ps::admin_view(
                ctx.stored.generation,
                app2.config.ai_slots,
                &rows,
                &ctx.facts,
            )
        } else {
            ps::member_view(&rows, &ctx.facts)
        })
    })
    .await;
    match work {
        Ok(Ok(body)) => answer(200, &body),
        Ok(Err(())) => damaged(),
        Err(_) => error(500, "Internal error"),
    }
}

/// The one writer: under the instance mutex, read the file, check the generation, apply,
/// validate, stage and rename. Runs to completion even if the client leaves.
async fn commit(app: &Arc<App>, data_dir: PathBuf, who: Who, change: Change) -> Response<Body> {
    let app2 = Arc::clone(app);
    let work = crate::egress::spawn_in_context(async move {
        tokio::task::spawn_blocking(move || {
            let _held = app2
                .provider_slots
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let Ok(ctx) = context(&app2, &data_dir, &who) else {
                // A damaged file is replaced only by a confirmed reset of everything, at the
                // generation after any it still shows.
                return match change {
                    Change::ResetAll(_) => {
                        let next = damaged_generation(&data_dir)
                            .checked_add(1)
                            .ok_or_else(SlotError::generation_exhausted)?;
                        write_file(&data_dir, &empty(next, &who))
                            .map_err(|()| SlotError::new("write_failed", "Internal error"))?;
                        fresh_view(&app2, &data_dir, &who)
                    }
                    _ => Err(damaged_error()),
                };
            };
            let current = ctx.stored.generation;
            let expected = match &change {
                Change::Put(w, _) => w.generation,
                Change::Reset(g, _) | Change::ResetAll(g) => *g,
            };
            if expected != current {
                return Err(SlotError::stale(current));
            }
            // A hand-edited generation at the top of the range is refused, never wrapped (R6).
            let generation = current
                .checked_add(1)
                .ok_or_else(SlotError::generation_exhausted)?;
            let next_slots = match &change {
                Change::Put(w, force) => {
                    let next = ps::apply(&ctx.stored, &ctx.seeds, &w.patches, &ctx.facts);
                    let changed: Vec<ps::Slot> = w.patches.iter().map(|(s, _)| *s).collect();
                    ps::validate(
                        &ps::effective(&next, &ctx.seeds),
                        &changed,
                        &ctx.facts,
                        *force,
                    )?;
                    next
                }
                Change::Reset(_, slot) => {
                    let mut next = ctx.stored.slots.clone();
                    next.remove(slot);
                    ps::record_owners(&mut next, &ctx.facts);
                    ps::validate_table(&ps::effective(&next, &ctx.seeds))?;
                    next
                }
                Change::ResetAll(_) => Default::default(),
            };
            let stored = Stored {
                generation,
                updated_at: u64::try_from(identity::now_ms()).unwrap_or(0),
                updated_by: Some(who.user.clone()),
                slots: next_slots,
            };
            write_file(&data_dir, &stored)
                .map_err(|()| SlotError::new("write_failed", "Internal error"))?;
            let rows = ps::rows(&stored.slots, &ctx.seeds);
            Ok(ps::admin_view(
                stored.generation,
                app2.config.ai_slots,
                &rows,
                &ctx.facts,
            ))
        })
        .await
    })
    .await;
    match work {
        Ok(Ok(Ok(body))) => answer(200, &body),
        Ok(Ok(Err(e))) if e.code == "write_failed" => error(500, "Internal error"),
        Ok(Ok(Err(e))) => refused(&e),
        _ => error(500, "Internal error"),
    }
}

fn damaged_error() -> SlotError {
    SlotError {
        status: 500,
        ..SlotError::new("slots_damaged", DAMAGED)
    }
}

/// An empty set at `generation`: what reset-all stores.
fn empty(generation: u64, who: &Who) -> Stored {
    Stored {
        generation,
        updated_at: u64::try_from(identity::now_ms()).unwrap_or(0),
        updated_by: Some(who.user.clone()),
        slots: Default::default(),
    }
}

/// The generation a damaged file still shows, if any (0 otherwise).
fn damaged_generation(data_dir: &Path) -> u64 {
    std::fs::read(file(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|doc| doc.get("generation").and_then(serde_json::Value::as_u64))
        .unwrap_or(0)
}

fn fresh_view(app: &App, data_dir: &Path, who: &Who) -> Result<serde_json::Value, SlotError> {
    let ctx = context(app, data_dir, who).map_err(|()| damaged_error())?;
    let rows = ps::rows(&ctx.stored.slots, &ctx.seeds);
    Ok(ps::admin_view(
        ctx.stored.generation,
        app.config.ai_slots,
        &rows,
        &ctx.facts,
    ))
}

// ---------------------------------------------------------------------------------------------
// The file.

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join(ps::FILE)
}

/// The stored file; an absent one is all seeded (generation 0). `Err`: damaged or unreadable.
fn read_file(data_dir: &Path) -> Result<Stored, ()> {
    match std::fs::read(file(data_dir)) {
        Ok(bytes) => Stored::parse(std::str::from_utf8(&bytes).map_err(|_| ())?).map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
        Err(_) => Err(()),
    }
}

fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// The process id in one of this writer's staged file names (`provider-slots.json.<pid>.<n>.tmp`),
/// or `None` for any other name.
fn staged_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(ps::FILE)?.strip_prefix('.')?;
    let (pid, n) = rest.strip_suffix(".tmp")?.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    pid.parse().ok()
}

/// How old another process's staged file must be before it is swept: a write stages, fsyncs and
/// renames in well under this, so a younger file may be another live process's in-flight write.
const STAGED_ORPHAN_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// Removes staged files another process of this writer left behind (a crash between staging and
/// the rename). Runs under the writer mutex; this process's own staged files are always removed
/// on failure, and only this exact name pattern is touched. Two processes can share one data
/// directory during an overlapping restart, so a file is swept only once its modification time is
/// over [`STAGED_ORPHAN_AGE`] old (noevia-rs#892 R5); one dated in the future is kept.
fn sweep_staged(data_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return;
    };
    let own = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let orphan = name
            .to_str()
            .and_then(staged_pid)
            .is_some_and(|pid| pid != own);
        if !orphan || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let aged = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STAGED_ORPHAN_AGE);
        if aged {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Stages the file next to its destination (mode 0600, fsynced), then renames it over.
fn write_file(data_dir: &Path, stored: &Stored) -> Result<(), ()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    sweep_staged(data_dir);
    let text = serde_json::to_string_pretty(&stored.to_json()).map_err(|_| ())?;
    let temporary = data_dir.join(format!(
        "{}.{}.{}.tmp",
        ps::FILE,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if stage(&options, &temporary, &text, &file(data_dir)).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(());
    }
    sync_dir(data_dir);
    Ok(())
}

fn stage(
    options: &std::fs::OpenOptions,
    temporary: &Path,
    text: &str,
    destination: &Path,
) -> std::io::Result<()> {
    let mut f = options.open(temporary)?;
    f.write_all(text.as_bytes())?;
    f.write_all(b"\n")?;
    f.sync_all()?;
    std::fs::rename(temporary, destination)
}

// ---------------------------------------------------------------------------------------------
// What a read or write works from (blocking: files, the store, the status cache).

fn context(app: &App, data_dir: &Path, who: &Who) -> Result<Context, ()> {
    let stored = read_file(data_dir)?;
    let seed_owner = if who.admin {
        who.user.clone()
    } else {
        instance_owner(app).unwrap_or_else(|| who.user.clone())
    };
    let dep = provider_routes::deployment();
    // The account's own provider view: another account's private rows are never borrowed (R4).
    let view = provider_routes::view(data_dir, &who.user, None, &dep);
    let seeds = seeds(app, data_dir, &seed_owner, &dep.id);
    let facts = Facts {
        viewer: who.user.clone(),
        providers: view
            .iter()
            .map(|row| provider_fact(app, row, &dep.id, &who.user))
            .collect(),
        devices: engine_devices(app),
    };
    ignored_sign_in_bindings(&stored, &facts);
    Ok(Context {
        stored,
        seeds,
        facts,
    })
}

/// #3977: a reference stored before sign-in rows became unselectable (a slot binding or a `cloud:` overflow entry
/// naming one) is ignored, never used: the views report `provider_missing` / `overflow_unavailable` and a save of
/// another slot is unaffected. One log line per stale reference, with the slot name only (no row id, no owner).
fn ignored_sign_in_bindings(stored: &Stored, facts: &Facts) {
    let sign_in = |pid: &str| facts.provider(pid).is_some_and(|p| !p.selectable);
    for (slot, record) in &stored.slots {
        if record.provider_id.as_deref().is_some_and(sign_in) {
            eprintln!(
                "noevia-server: provider slot {} is bound to a sign-in provider row; ignored (#3977)",
                slot.as_str()
            );
        }
        let stale = record
            .policy
            .overflow_order
            .iter()
            .filter_map(|e| e.strip_prefix(ps::CLOUD_PREFIX))
            .filter(|pid| sign_in(pid))
            .count();
        for _ in 0..stale {
            eprintln!(
                "noevia-server: provider slot {} has a sign-in provider row in its overflow; ignored (#3977)",
                slot.as_str()
            );
        }
    }
}

/// The first active administrator: whose settings a member's read is seeded from.
fn instance_owner(app: &App) -> Option<String> {
    app.identity.store_blocking().ok().and_then(|s| {
        s.read(|r| {
            r.row(
                "SELECT id FROM users WHERE role='admin' AND (disabled_at IS NULL OR disabled_at=0) ORDER BY created_at LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
        })
        .ok()
        .flatten()
    })
}

fn seeds(app: &App, data_dir: &Path, owner: &str, default_id: &str) -> Seeds {
    let roles = server_projects::store::user_dir(data_dir, owner)
        .map(|dir| crate::auto_roles_routes::read_roles(&dir))
        .map(|roles| serde_json::Value::Object(js_value(&roles)))
        .unwrap_or_default();
    let decision = app
        .identity
        .store_blocking()
        .ok()
        .and_then(|s| s.read(crate::decision_settings_routes::saved).ok())
        .and_then(|saved| saved.get("model").as_str().map(str::to_owned));
    let embedding = embedding_migration::config::read_state(&data_dir.join(EMBEDDING_CONFIG))
        .ok()
        .flatten()
        .map(|state| state.active.model);
    Seeds {
        default_provider: default_id.to_owned(),
        decision,
        embedding,
        ..Seeds::default()
    }
    .with_auto_roles(&roles)
}

/// The roles document's string fields (all the seed reads) as serde JSON.
fn js_value(v: &JValue) -> serde_json::Map<String, serde_json::Value> {
    match v {
        JValue::Obj(items) => items
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), serde_json::Value::from(s))))
            .collect(),
        _ => serde_json::Map::new(),
    }
}

/// One provider row as slot validation and the views see it. The driver is the one the registry
/// lists (`provider_routes` `effective_driver`, repeated here so that file is not changed).
fn provider_fact(app: &App, row: &ViewRow, default_id: &str, owner: &str) -> ProviderFact {
    let raw = &row.raw;
    let id = raw.get("id").as_str().unwrap_or_default().to_owned();
    let is_default = id == default_id;
    let chatgpt = provider_routes::is_chatgpt(raw);
    let shared = provider_routes::is_shared(row);
    let driver = raw
        .get("driver")
        .as_str()
        .and_then(crate::provider_drivers::find)
        .map_or_else(
            || crate::provider_drivers::infer_driver(is_default, chatgpt),
            |spec| spec.id,
        );
    let driver_label = crate::provider_drivers::find(driver)
        .map_or(driver, |spec| spec.label)
        .to_owned();
    let enabled = is_default || server_reasoning_settings::read::is_provider_enabled(raw, true);
    let owner_key = if is_default || shared {
        None
    } else {
        Some(owner)
    };
    let catalogue = app
        .provider_status
        .get(owner_key, &id)
        .filter(|s| s.status == "ready")
        .map(|s| {
            s.models
                .into_iter()
                .map(|m| ps::CatalogueModel {
                    id: m.id,
                    kind: m.kind.to_owned(),
                })
                .collect()
        });
    ProviderFact {
        id,
        cloud: crate::provider_drivers::is_cloud(driver),
        driver: driver.to_owned(),
        driver_label,
        enabled,
        // #3977: a sign-in row, private or shared, never serves a slot or an overflow.
        selectable: !provider_routes::is_sign_in_row(raw),
        private: !(is_default || shared),
        member_visible: (is_default || shared) && !chatgpt,
        catalogue,
    }
}

/// The engine's lanes from the host facts this process last read (never a probe).
fn engine_devices(app: &App) -> Option<Vec<ps::Device>> {
    let (_, reader) = app.config.inference_budget.as_ref()?;
    let gpus: Vec<ps::EngineGpu> = reader
        .cached_gpus()?
        .into_iter()
        .map(|(id, gib)| ps::EngineGpu {
            id,
            vram_mib: (gib.is_finite() && gib >= 0.0).then(|| (gib * 1024.0).round() as u64),
        })
        .collect();
    ps::devices_from_engine(Some(&gpus))
}
