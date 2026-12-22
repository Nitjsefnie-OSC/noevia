//! Provider status cache and background poller (`GET /api/providers/status`, `aiProviders`).
//!
//! Probes through `provider_test_routes::probe_models_endpoint` and so the shared probe
//! (`provider_probe`, noevia-rs#934): every row is probed as a stored row's own address (a public
//! address allowed, link-local and cloud metadata never), its name resolved once and the
//! connection pinned to the checked addresses. Entries carry no address (#935). Never holds a lock
//! across `.await`. At most one poller runs per process.

use crate::provider_probe::Scope;
use crate::provider_routes::{self, ViewRow};
use crate::provider_test_routes::{self, or_empty, probe_models_endpoint, ProbeModelsError};
use crate::App;
use js_json::JValue;
use server_projects::{provider_model_prefs, provider_rows};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

static POLLER_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub struct ModelStatus {
    pub id: String,
    pub kind: &'static str,
    /// Plan 7.2: the engine reported that this model failed to load; the plain sentence why.
    pub failed_reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CachedStatus {
    pub id: String,
    pub status: &'static str,
    pub reason: Option<&'static str>,
    pub checked_at: u64,
    pub version: Option<String>,
    pub models: Vec<ModelStatus>,
    pub error: Option<String>,
}

impl CachedStatus {
    fn to_json(&self) -> JValue {
        let models = self
            .models
            .iter()
            .map(|m| {
                let mut fields = vec![
                    ("id", JValue::Str(m.id.clone())),
                    ("kind", JValue::Str(m.kind.into())),
                ];
                if let Some(reason) = &m.failed_reason {
                    fields.push(("failed", JValue::Bool(true)));
                    fields.push(("failedReason", JValue::Str(reason.clone())));
                }
                JValue::obj(fields)
            })
            .collect();
        let mut items = vec![
            ("id".to_owned(), JValue::Str(self.id.clone())),
            ("status".to_owned(), JValue::Str(self.status.into())),
            ("checkedAt".to_owned(), JValue::Num(self.checked_at as f64)),
            ("models".to_owned(), JValue::Arr(models)),
        ];
        if let Some(v) = &self.version {
            items.push(("version".to_owned(), JValue::Str(v.clone())));
        }
        if let Some(r) = self.reason {
            items.push(("reason".to_owned(), JValue::Str(r.into())));
        }
        if let Some(e) = &self.error {
            items.push(("error".to_owned(), JValue::Str(e.clone())));
        }
        JValue::obj(items)
    }
}

#[derive(Default)]
pub struct StatusCache {
    entries: RwLock<HashMap<(Option<String>, String), CachedStatus>>,
}

impl StatusCache {
    pub fn get(&self, owner: Option<&str>, id: &str) -> Option<CachedStatus> {
        let key = (owner.map(str::to_owned), id.to_owned());
        self.entries
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
    }

    pub fn insert(&self, owner: Option<&str>, id: &str, status: CachedStatus) {
        let key = (owner.map(str::to_owned), id.to_owned());
        self.entries
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, status);
    }

    pub fn invalidate(&self, owner: Option<&str>, id: &str) {
        let key = (owner.map(str::to_owned), id.to_owned());
        self.entries
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
    }
}

fn non_engine_model_kind(item: &JValue) -> &'static str {
    for key in ["kind", "type", "object", "capability"] {
        if let Some(v) = item.get(key).as_str() {
            if v.eq_ignore_ascii_case("embedding") || v.eq_ignore_ascii_case("embeddings") {
                return "embedding";
            }
        }
    }
    "chat"
}

pub(crate) fn extract_models(body: &JValue, is_engine: bool) -> Vec<ModelStatus> {
    let JValue::Arr(rows) = body.get("data") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for item in rows {
        let id = match item.get("id") {
            JValue::Str(s) => s3_sign::js_trim(s).to_string(),
            _ => String::new(),
        };
        let units = id.encode_utf16().count();
        if id.is_empty()
            || units > 200
            || id.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
            || seen.contains(&id)
        {
            continue;
        }
        let kind = if is_engine {
            crate::model_header_kind::cached_row_kind(&id)
                .map(|k| k.as_str())
                .unwrap_or("chat")
        } else {
            non_engine_model_kind(item)
        };
        seen.push(id.clone());
        let failed_reason = load_failure(item);
        out.push(ModelStatus {
            id,
            kind,
            failed_reason,
        });
        if out.len() >= provider_test_routes::MODELS_MAX {
            break;
        }
    }
    out
}

/// Plan 7.2: the engine's own load state for one listed model. A router-mode engine lists each
/// model with `status: {value, failed, exit_code}`; `failed` set means its last load ended with the
/// child process gone. The answer is one plain sentence (never the engine's log text), or none.
fn load_failure(item: &JValue) -> Option<String> {
    let status = item.get("status");
    if !status.get("failed").truthy() {
        return None;
    }
    Some(match status.get("exit_code").as_num() {
        Some(code) if code.is_finite() && code.fract() == 0.0 && code.abs() < 1e9 => {
            format!("The engine stopped while loading it (exit code {code}).")
        }
        _ => "The engine could not load it.".to_owned(),
    })
}

/// Plan 7.5: the stored per-model choices of one row (its map in the model-prefs store,
/// `{<model id>: {hidden?, favourite?}}`, never a field of the row itself) on each model of a status
/// entry, both always present (false when unset).
pub(crate) fn with_model_prefs(entry: JValue, prefs: &JValue) -> JValue {
    let JValue::Obj(mut items) = entry else {
        return entry;
    };
    for (key, value) in &mut items {
        if key != "models" {
            continue;
        }
        let JValue::Arr(models) = value else { continue };
        for model in models.iter_mut() {
            let id = or_empty(model.get("id"));
            let pref = prefs.get(&id);
            if let JValue::Obj(fields) = model {
                for flag in ["hidden", "favourite"] {
                    let on = matches!(pref.get(flag), JValue::Bool(true));
                    fields.push((flag.to_owned(), JValue::Bool(on)));
                }
            }
        }
    }
    JValue::Obj(items)
}

/// noevia#4074: `entry` as one a chat may pick from: its `chatSource`, and `pickable: true` on every chat model
/// that has not failed and whose id can be sent. The row is checked by the caller.
pub(crate) fn with_chat_source(entry: JValue) -> JValue {
    let entry = provider_routes::marked_chat_source(entry);
    let JValue::Obj(mut items) = entry else {
        return entry;
    };
    for (key, value) in &mut items {
        if key != "models" {
            continue;
        }
        let JValue::Arr(models) = value else { continue };
        for model in models.iter_mut() {
            let usable = model.get("kind").as_str() == Some("chat")
                && !matches!(model.get("failed"), JValue::Bool(true))
                && crate::gateway::provider_model_ok(&or_empty(model.get("id")));
            if let (true, JValue::Obj(fields)) = (usable, model) {
                fields.push((provider_routes::PICKABLE.to_owned(), JValue::Bool(true)));
            }
        }
    }
    JValue::Obj(items)
}

/// An upstream-reported version, as shown to the UI: control characters dropped, trimmed, and at
/// most [`VERSION_MAX`] characters; empty reads as none.
const VERSION_MAX: usize = 64;

fn clean_version(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(VERSION_MAX)
        .collect();
    let cleaned = cleaned.trim_end().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

async fn probe_row(
    app: &Arc<App>,
    owner_user: Option<&str>,
    owner_admin: bool,
    row: &ViewRow,
    is_engine: bool,
) -> CachedStatus {
    let id = or_empty(row.raw.get("id"));
    let checked_at = u64::try_from(crate::identity::now_ms()).unwrap_or(0);
    if provider_routes::is_chatgpt(&row.raw) {
        let conn = match owner_user {
            Some(u) => provider_routes::connection_of(app, u).await,
            None => None,
        };
        let connected = conn == Some("connected");
        return CachedStatus {
            id,
            status: if connected { "ready" } else { "warning" },
            reason: (!connected).then_some("unauthenticated"),
            checked_at,
            version: None,
            models: Vec::new(),
            error: (!connected).then(|| "ChatGPT account not connected".to_owned()),
        };
    }
    let base_url = or_empty(row.raw.get("baseUrl"));
    match probe_models_endpoint(app, owner_admin, Scope::StoredRow, &base_url, &row.key).await {
        Ok(body) => {
            let version = body.get("version").as_str().and_then(clean_version);
            let models = extract_models(&body, is_engine);
            CachedStatus {
                id,
                status: "ready",
                reason: None,
                checked_at,
                version,
                models,
                error: None,
            }
        }
        Err(ProbeModelsError::InvalidUrl(msg)) => CachedStatus {
            id,
            status: "error",
            reason: Some("invalid_url"),
            checked_at,
            version: None,
            models: Vec::new(),
            error: Some(msg.to_owned()),
        },
        Err(ProbeModelsError::NotApproved) => CachedStatus {
            id,
            status: "error",
            reason: Some("not_approved"),
            checked_at,
            version: None,
            models: Vec::new(),
            error: Some(provider_test_routes::NOT_APPROVED.to_owned()),
        },
        Err(ProbeModelsError::NotAllowed) => CachedStatus {
            id,
            status: "error",
            reason: Some("not_allowed"),
            checked_at,
            version: None,
            models: Vec::new(),
            error: Some(provider_test_routes::NOT_ALLOWED.to_owned()),
        },
        Err(ProbeModelsError::ProviderStatus(status)) => {
            let reason = match status {
                404 => "not_found",
                401 | 403 => "unauthenticated",
                _ => "unavailable",
            };
            CachedStatus {
                id,
                status: "error",
                reason: Some(reason),
                checked_at,
                version: None,
                models: Vec::new(),
                error: Some(format!("provider returned {status}")),
            }
        }
        Err(ProbeModelsError::Thrown(msg)) => CachedStatus {
            id,
            status: "error",
            reason: Some("unavailable"),
            checked_at,
            version: None,
            models: Vec::new(),
            error: Some(msg.to_owned()),
        },
    }
}

pub async fn status_for_caller(
    app: &Arc<App>,
    data_dir: PathBuf,
    user: &str,
    admin: bool,
    browser: bool,
) -> JValue {
    let chatgpt = provider_routes::chatgpt_on(app).await;
    let user_owned = user.to_owned();
    let rows = tokio::task::spawn_blocking(move || {
        let dep = provider_routes::deployment();
        let keys = crate::provider_deployment::load_keys(&data_dir);
        let list = provider_routes::view(&data_dir, &user_owned, keys.as_ref(), &dep)
            .into_iter()
            .filter(|r| {
                !provider_routes::is_chatgpt(&r.raw) || (chatgpt && !provider_routes::is_shared(r))
            })
            .collect::<Vec<_>>();
        // Plan 7.5: the choices, from their own files (never the key files): the shared store for
        // shared rows and the default row, the account's for its private rows.
        let shared_prefs = provider_model_prefs::read_shared(&data_dir);
        let user_prefs = server_projects::store::user_dir(&data_dir, &user_owned)
            .map(|dir| provider_model_prefs::read_user(&dir))
            .unwrap_or_default();
        (dep.id, list, shared_prefs, user_prefs)
    })
    .await;

    let Ok((default_id, rows, shared_prefs, user_prefs)) = rows else {
        return JValue::obj([("providers", JValue::Arr(Vec::new()))]);
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id = or_empty(row.raw.get("id"));
        let is_default = id == default_id;
        if !is_default
            && !server_reasoning_settings::read::is_provider_enabled(
                &row.raw,
                app.config.ai_providers,
            )
        {
            let checked_at = u64::try_from(crate::identity::now_ms()).unwrap_or(0);
            out.push(
                CachedStatus {
                    id,
                    status: "disabled",
                    reason: Some("disabled"),
                    checked_at,
                    version: None,
                    models: Vec::new(),
                    error: None,
                }
                .to_json(),
            );
            continue;
        }
        let shared = is_default || provider_routes::is_shared(&row);
        let owner_key = if shared { None } else { Some(user) };
        let prefs = if is_default || row.from_shared_file {
            provider_model_prefs::for_provider(&shared_prefs, &id)
        } else {
            provider_model_prefs::for_provider(&user_prefs, &id)
        };
        let shown = |status: &CachedStatus| {
            let entry = with_model_prefs(status.to_json(), prefs);
            // A ready ChatGPT row is a connected one; like the listing, only its owner's browser may pick it.
            let connection = (status.status == "ready").then_some("connected");
            if app.config.per_chat_model
                && connection.is_some()
                && provider_routes::pickable_listed(&row, &default_id, browser, connection)
            {
                with_chat_source(entry)
            } else {
                entry
            }
        };
        if let Some(cached) = app.provider_status.get(owner_key, &id) {
            out.push(shown(&cached));
            continue;
        }
        let owner_admin = if shared { true } else { admin };
        let probed = probe_row(app, Some(user), owner_admin, &row, is_default).await;
        app.provider_status.insert(owner_key, &id, probed.clone());
        out.push(shown(&probed));
    }
    JValue::obj([("providers", JValue::Arr(out))])
}

pub(crate) fn is_user_admin(app: &App, user_id: &str) -> bool {
    let Ok(store) = app.identity.store_blocking() else {
        return false;
    };
    store
        .read(|r| {
            r.row(
                "SELECT role FROM users WHERE id=?1 AND (disabled_at IS NULL OR disabled_at=0)",
                [user_id],
                |row| row.get::<_, String>(0),
            )
        })
        .ok()
        .flatten()
        .is_some_and(|role| role == "admin")
}

pub async fn refresh_all(app: &Arc<App>) {
    let Some(data_dir) = app.config.data_dir.clone() else {
        return;
    };
    let app_clone = Arc::clone(app);
    let targets = tokio::task::spawn_blocking(move || {
        let dep = provider_routes::deployment();
        let keys = crate::provider_deployment::load_keys(&data_dir);
        let mut items: Vec<(Option<String>, bool, bool, ViewRow)> = Vec::new();
        for r in provider_routes::view(&data_dir, "", keys.as_ref(), &dep) {
            let is_default = provider_routes::has_string_id(&r.raw, &dep.id);
            items.push((None, true, is_default, r));
        }
        let users_dir = data_dir.join("users");
        if let Ok(entries) = std::fs::read_dir(&users_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(uid) = name.to_str() else { continue };
                let user_ok =
                    uid.len() == 36 && uid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
                if !user_ok || !entry.path().join(provider_rows::FILE).exists() {
                    continue;
                }
                let owner_admin = is_user_admin(&app_clone, uid);
                for r in provider_routes::view(&data_dir, uid, keys.as_ref(), &dep) {
                    let is_default = provider_routes::has_string_id(&r.raw, &dep.id);
                    if is_default || provider_routes::is_shared(&r) {
                        continue;
                    }
                    items.push((Some(uid.to_owned()), owner_admin, false, r));
                }
            }
        }
        items
    })
    .await;

    let Ok(items) = targets else { return };
    for (owner, owner_admin, is_default, row) in items {
        if !is_default
            && !server_reasoning_settings::read::is_provider_enabled(
                &row.raw,
                app.config.ai_providers,
            )
        {
            continue;
        }
        let id = or_empty(row.raw.get("id"));
        let probed = probe_row(app, owner.as_deref(), owner_admin, &row, is_default).await;
        app.provider_status.insert(owner.as_deref(), &id, probed);
    }
}

/// Spawn the single background status poller for this process.
pub fn spawn(
    app: Arc<App>,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) -> Option<tokio::task::JoinHandle<()>> {
    if !app.config.ai_providers {
        return None;
    }
    if POLLER_ACTIVE
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return None;
    }
    let interval = Duration::from_secs(app.config.provider_status_interval_secs.max(15));
    let app_for_ctx = Arc::clone(&app);
    // Each check is a `GET <provider>/models` with no body: nothing of any account is in it.
    let job = crate::egress::BackgroundJob::ProviderStatus;
    let poll = async move {
        loop {
            if *stop_rx.borrow() {
                break;
            }
            refresh_all(&app).await;
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
            }
        }
        POLLER_ACTIVE.store(false, Ordering::SeqCst);
    };
    Some(crate::egress::spawn_in_context(async move {
        crate::egress::scope_job(&app_for_ctx, job, poll).await
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::model_header_kind::{remember_row_kind, ModelKind};

    #[test]
    fn upstream_version_is_trimmed_stripped_of_controls_and_capped() {
        assert_eq!(clean_version("  b1234\n"), Some("b1234".to_owned()));
        assert_eq!(clean_version("v1\u{1b}[31m.2"), Some("v1[31m.2".to_owned()));
        assert_eq!(clean_version(" \t\r "), None);
        let long = "x".repeat(500);
        assert_eq!(
            clean_version(&long).map(|v| v.chars().count()),
            Some(VERSION_MAX)
        );
    }

    #[test]
    fn model_kind_uses_classifier_for_engine_and_metadata_only_for_others() {
        remember_row_kind("engine-helper-1", ModelKind::Embedding);
        remember_row_kind("engine-draft-1", ModelKind::Drafter);
        let body = js_json::parse(
            r#"{"data":[{"id":"engine-helper-1"},{"id":"engine-draft-1"},{"id":"engine-unclassified"}]}"#,
        )
        .unwrap();
        let engine_models = extract_models(&body, true);
        assert_eq!(engine_models[0].kind, "embedding");
        assert_eq!(engine_models[1].kind, "drafter");
        assert_eq!(engine_models[2].kind, "chat");

        // Non-engine NEVER infers from model name, only from server metadata.
        let ext_body = js_json::parse(
            r#"{"data":[{"id":"text-embedding-3-large"},{"id":"m2","object":"embedding"}]}"#,
        )
        .unwrap();
        let ext_models = extract_models(&ext_body, false);
        assert_eq!(ext_models[0].kind, "chat");
        assert_eq!(ext_models[1].kind, "embedding");
    }
}
