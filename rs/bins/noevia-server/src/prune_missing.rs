//! `POST /api/models/prune-missing` (core `routes/models.cjs` `pruneMissingPresets`, #1695/#1698): remove the
//! models.ini section of every model whose file is gone, then ask the router to re-read the file.
//!
//! A section goes only when the folder scan says its file is missing (`missingFile`) and the model manager's own
//! listing says it has none (`hasFile: false`); Laya, sidecar models and presets served elsewhere are never
//! touched. The scan and the manager's listing come from the same folder, so a folder that is briefly gone would
//! look like every model deleted: the prune then refuses (409 `scanUntrusted`) when the scan lists no file or when
//! more than half of the ordinary presets would go. Idempotent: a second run finds nothing to do.
//!
//! The scan is taken from the manager now, never from Core's cache (a cached scan could be the glitch itself).
//! After the removals each name's role references, last-loaded entry and identity cache are cleared, as Core did.
use crate::App;
use js_json::JValue;
use serde_json::json;
use std::sync::Arc;

pub const PATH: &str = "/api/models/prune-missing";

const SCAN_UNTRUSTED: &str = "The model folder looks unavailable, so nothing was removed.";
const LIST_FAILED: &str = "Could not list installed models.";

/// The answer: status and JSON text, in Node's key order.
pub struct Answer {
    pub status: u16,
    pub body: String,
}

/// Node's key order: `error`, then `code`.
fn refuse(status: u16, error: &str, code: Option<&str>) -> Answer {
    let body = match code {
        Some(code) => format!(r#"{{"error":{},"code":{}}}"#, json!(error), json!(code)),
        None => format!(r#"{{"error":{}}}"#, json!(error)),
    };
    Answer { status, body }
}

/// An ordinary preset: not Laya, not a sidecar's model, not served elsewhere, a preset (or no source).
fn ordinary(row: &JValue) -> bool {
    row.get("system").as_bool() != Some(true)
        && row.get("servedElsewhere").as_bool() != Some(true)
        && row.get("sidecarProtected").as_bool() != Some(true)
        && match row.get("source") {
            JValue::Null | JValue::Undefined => true,
            s => s.as_str() == Some("preset"),
        }
}

/// `user` is the signed-in administrator (the roles cleared for that account are the ones Core reported).
pub async fn run(app: &Arc<App>, user: &str) -> Answer {
    if app.config.model_manager_scan_native {
        app.model_scan_cache.clear();
    }
    let loader = &app.config.model_manager_scan;
    let Some(scan) = loader.fresh_scan().await.filter(|s| !s.is_empty()) else {
        return refuse(409, SCAN_UNTRUSTED, Some("scanUntrusted"));
    };
    let Ok(installed) = crate::model_state_routes::installed_now(app, &scan).await else {
        return refuse(502, LIST_FAILED, None);
    };
    let ordinary: Vec<&JValue> = installed
        .iter()
        .filter(|m| {
            ordinary(m)
                && !m
                    .get("name")
                    .as_str()
                    .is_some_and(|name| app.config.maint.is_pinned_brain(name))
        })
        .collect();
    let missing_names: Vec<String> = ordinary
        .iter()
        .filter(|m| m.get("missingFile").as_bool() == Some(true))
        .filter_map(|m| m.get("name").as_str().map(str::to_owned))
        .collect();
    // #3502: never prune a preset whose `model =` path points outside `MODELS_DIR` (for example `/library/...`
    // when the library root is unset or slow, or another mount), because that file may still exist.
    let presets = match app.config.sizing.presets_path() {
        Some(path) if !missing_names.is_empty() => {
            let path = path.to_path_buf();
            tokio::task::spawn_blocking(move || crate::model_sizing::read_presets(&path).ok())
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    let mut pinned_router_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let router_paths: std::collections::HashMap<String, String> = if !missing_names.is_empty() {
        match app.config.maint.router.as_ref() {
            Some(router) => {
                let listing = router.models(None).await.ok().filter(|l| l.ok);
                listing
                    .as_ref()
                    .and_then(|l| crate::model_maint::router::rows(&l.body))
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|r| {
                                let id =
                                    r.get("id").and_then(serde_json::Value::as_str)?.to_owned();
                                if app.config.maint.is_pinned_brain_row(r) {
                                    pinned_router_ids.insert(id.clone());
                                }
                                let path = crate::model_state_routes::listing_row_path(r)?;
                                Some((id, path))
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            None => std::collections::HashMap::new(),
        }
    } else {
        std::collections::HashMap::new()
    };
    let mut candidates: Vec<String> = Vec::new();
    let mut kept_outside: Vec<String> = Vec::new();
    for name in missing_names {
        if pinned_router_ids.contains(&name) {
            continue;
        }
        let Some(ref p) = presets else {
            // Fail closed when models.ini cannot be read: never prune an unconfirmed preset.
            kept_outside.push(name);
            continue;
        };
        let ini_raw = p.files(&name).0;
        let ini_rel = match ini_raw.as_deref() {
            Some(raw) => match crate::delete_model::models_relative_path(raw) {
                Some(rel) => Some(rel),
                None => {
                    kept_outside.push(name);
                    continue;
                }
            },
            None if p.has_section(&name) => {
                match crate::delete_model::models_relative_path(&format!("/models/{name}.gguf")) {
                    Some(rel) => Some(rel),
                    None => {
                        kept_outside.push(name);
                        continue;
                    }
                }
            }
            None => None,
        };
        let router_rel = match router_paths.get(&name).map(String::as_str) {
            Some(raw) => match crate::delete_model::models_relative_path(raw) {
                Some(rel) => Some(rel),
                None => {
                    kept_outside.push(name);
                    continue;
                }
            },
            None => None,
        };
        match (ini_rel, router_rel) {
            (Some(i), Some(r)) if i == r => candidates.push(name),
            (Some(_), Some(_)) => kept_outside.push(name),
            (Some(_), None) | (None, Some(_)) => candidates.push(name),
            (None, None) => kept_outside.push(name),
        }
    }
    if !candidates.is_empty() && candidates.len() * 2 > ordinary.len() {
        return refuse(409, SCAN_UNTRUSTED, Some("scanUntrusted"));
    }
    if candidates.is_empty() {
        return Answer {
            status: 200,
            body: format!(
                r#"{{"removed":[],"kept":{},"reloaded":false}}"#,
                json!(kept_outside)
            ),
        };
    }
    // The sections go and the router re-reads models.ini inside one hold (#2219).
    let sweep = async {
        let (mut removed, mut kept) = (Vec::new(), kept_outside);
        for name in candidates {
            if loader.remove_section(&name, true).await.removed {
                removed.push(name);
            } else {
                kept.push(name);
            }
        }
        (removed, kept)
    };
    let ((removed, kept), reloaded) = match app
        .config
        .maint
        .write_presets_held(|| sweep, |(removed, _)| !removed.is_empty())
        .await
    {
        Ok(done) => done,
        Err(o) => {
            return Answer {
                status: o.status,
                body: o.body,
            }
        }
    };
    if let Some(data_dir) = app.config.data_dir.as_deref() {
        for name in &removed {
            // Core awaits clearRoleReferences; the section is gone either way, so a failure is not an answer.
            let _ =
                crate::auto_roles_routes::clear_role_references(app, data_dir, user, name).await;
        }
    }
    for name in &removed {
        crate::auto_roles_routes::forget_model(app, name).await;
    }
    if app.config.model_manager_scan_native && !removed.is_empty() {
        app.model_scan_cache.clear();
    }
    Answer {
        status: 200,
        body: format!(
            r#"{{"removed":{},"kept":{},"reloaded":{reloaded}}}"#,
            json!(removed),
            json!(kept)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[allow(clippy::unwrap_used, clippy::indexing_slicing)]
    async fn prune_missing_exempts_pinned_brain_and_preserves_unset_baseline() {
        use axum::{body::Body, http::Request, http::Response};
        use std::sync::Mutex;

        let removed_sections: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let removed_loader = Arc::clone(&removed_sections);

        let router_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let router_base = format!("http://{}", router_listener.local_addr().unwrap());
        let router_app = axum::Router::new().fallback(move |req: Request<Body>| async move {
            let path = req.uri().path().to_owned();
            let query = req.uri().query().unwrap_or("");
            if path.starts_with("/gate/v1/") {
                let (status, body) = match (req.method().as_str(), path.as_str()) {
                    ("POST", "/gate/v1/maintenance") => (
                        201,
                        r#"{"hold":"0123456789abcdef0123456789abcdef","idle_ttl_ms":600000}"#,
                    ),
                    ("DELETE", _) => (204, ""),
                    _ => (200, "{}"),
                };
                return Response::builder()
                    .status(status)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap();
            }
            if path == "/models" && query == "reload=1" {
                return Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"success":true}"#))
                    .unwrap();
            }
            Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"data":[
                        {"id":"qa-present","source":"preset","status":{"value":"unloaded","args":["--model","/models/qa-present.gguf"]}},
                        {"id":"qa-present-2","source":"preset","status":{"value":"unloaded","args":["--model","/models/qa-present-2.gguf"]}},
                        {"id":"synthetic-brain","source":"preset","status":{"value":"unloaded","args":["--model","/models/synthetic-brain.gguf"]}},
                        {"id":"qa-gone","source":"preset","status":{"value":"unloaded","args":["--model","/models/qa-gone.gguf"]}}
                    ]}"#,
                ))
                .unwrap()
        });
        let router_srv = crate::egress::spawn_in_context(async move {
            axum::serve(router_listener, router_app).await.unwrap();
        });

        let loader_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let loader_base = format!("http://{}", loader_listener.local_addr().unwrap());
        let loader_app = axum::Router::new().fallback(move |req: Request<Body>| {
            let removed = Arc::clone(&removed_loader);
            async move {
                let path = req.uri().path().to_owned();
                if req.method() == "GET" && path == "/api/v1/models" {
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"models":[
                                {"modelId":"qa-present","sections":["qa-present"]},
                                {"modelId":"qa-present-2","sections":["qa-present-2"]}
                            ]}"#,
                        ))
                        .unwrap();
                }
                if req.method() == "GET" && path == "/api/v1/sections" {
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"revision":"r1","sections":[
                                {"name":"qa-present","hasFile":true},
                                {"name":"qa-present-2","hasFile":true},
                                {"name":"synthetic-brain","hasFile":false},
                                {"name":"qa-gone","hasFile":false}
                            ]}"#,
                        ))
                        .unwrap();
                }
                if req.method() == "DELETE" {
                    if let Some(name) = path.strip_prefix("/api/v1/sections/") {
                        removed.lock().unwrap().push(name.to_owned());
                    }
                    return Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"ok":true}"#))
                        .unwrap();
                }
                Response::builder()
                    .status(404)
                    .body(Body::from("{}"))
                    .unwrap()
            }
        });
        let loader_srv = crate::egress::spawn_in_context(async move {
            axum::serve(loader_listener, loader_app).await.unwrap();
        });

        let core_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core_base = format!("http://{}", core_listener.local_addr().unwrap());
        let core_app = axum::Router::new().fallback(move |req: Request<Body>| async move {
            let path = req.uri().path().to_owned();
            let (status, body) = if path == "/internal/models/facts" {
                (200, r#"{"sidecarNames":[],"sidecarLoaded":[],"scan":[]}"#)
            } else if path == "/internal/model-maintenance/lease" {
                (
                    201,
                    r#"{"lease":"0123456789abcdef0123456789abcdef","generation":1,"ttlMs":120000,"renewMs":30000,"hardMs":3600000}"#,
                )
            } else if req.method() == "DELETE" {
                (204, "")
            } else {
                (200, r#"{"ok":true}"#)
            };
            Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap()
        });
        let core_srv = crate::egress::spawn_in_context(async move {
            axum::serve(core_listener, core_app).await.unwrap();
        });

        let make_app = |pinned: Option<&str>| {
            let dir = tempfile::tempdir().unwrap();
            let ini = dir.path().join("models.ini");
            std::fs::write(
                &ini,
                "version = 1\n[qa-present]\nmodel = /models/qa-present.gguf\n[qa-present-2]\nmodel = /models/qa-present-2.gguf\n[synthetic-brain]\nmodel = /models/synthetic-brain.gguf\n[qa-gone]\nmodel = /models/qa-gone.gguf\n",
            )
            .unwrap();
            let db = server_store::rusqlite::Connection::open(server_store::db_path(dir.path()))
                .unwrap();
            db.execute_batch(include_str!(
                "../../../crates/server-store/tests/fixtures/node-schema.sql"
            ))
            .unwrap();
            drop(db);
            let data = dir.path().to_string_lossy().into_owned();
            let cfg = crate::config::Config::from_lookup(|k| match k {
                "NOEVIA_LEGACY_UPSTREAM" => Some(core_base.clone()),
                "NOEVIA_PROJECT_STORE_TOKEN" => {
                    Some("synthetic-store-token-0123456789abcdef".into())
                }
                "UI_DATA_DIR" => Some(data.clone()),
                "MODEL_MANAGER_KIND" => Some("llamacpp".into()),
                "MODEL_MANAGER_BASE_URL" => Some(router_base.clone()),
                "MODEL_LOADER_URL" => Some(loader_base.clone()),
                "INFERENCE_GATE_ADMIN_TOKEN" => Some("synthetic-admin-token".into()),
                "LLAMACPP_PRESET_PATH" => Some(ini.display().to_string()),
                "NOEVIA_PINNED_BRAIN_MODEL" => pinned.map(str::to_owned),
                _ => None,
            })
            .unwrap();
            (dir, App::new(cfg))
        };

        // 1. Pinned brain configured: prune-missing removes ONLY qa-gone and spares synthetic-brain.
        let (_d1, app_pinned) = make_app(Some(" synthetic-brain "));
        let reply = run(&app_pinned, "admin-1").await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let parsed: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(parsed["removed"], json!(["qa-gone"]));
        assert_eq!(
            *removed_sections.lock().unwrap(),
            vec!["qa-gone".to_owned()]
        );

        // 2. Unset NOEVIA_PINNED_BRAIN_MODEL: exact baseline behavior prunes both missing sections.
        removed_sections.lock().unwrap().clear();
        let (_d2, app_unset) = make_app(None);
        let reply = run(&app_unset, "admin-1").await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let parsed: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(parsed["removed"], json!(["synthetic-brain", "qa-gone"]));

        router_srv.abort();
        loader_srv.abort();
        core_srv.abort();
    }
}
