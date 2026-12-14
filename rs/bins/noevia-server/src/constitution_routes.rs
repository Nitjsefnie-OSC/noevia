//! Versioned, SHA-256 hash-pinned Core Constitution storage and role-gated routes.
//!
//!   GET  /api/constitution                 — any signed-in user (members read-only)
//!   PUT  /api/admin/constitution           — admin cookie session only (audited)
//!   GET  /api/admin/constitution/history   — admin only
//!   POST /api/admin/constitution/rollback  — admin cookie session only (audited, hash-verified)

use crate::identity::{self, creds_of, now_ms};
use crate::App;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_CONTENT_BYTES: usize = 128 * 1024;
const MAX_SUMMARY_CHARS: usize = 200;

pub fn owns(path: &str) -> bool {
    matches!(
        path,
        "/api/constitution"
            | "/api/admin/constitution"
            | "/api/admin/constitution/history"
            | "/api/admin/constitution/rollback"
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VersionEntry {
    seq: u64,
    sha256: String,
    author_id: String,
    created_at: i64,
    summary: String,
    filename: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ConstitutionIndex {
    active_seq: Option<u64>,
    versions: Vec<VersionEntry>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn dir_root(app: &App) -> Option<PathBuf> {
    app.config.data_dir.as_ref().map(|d| d.join("constitution"))
}

fn versions_dir(root: &Path) -> PathBuf {
    root.join("versions")
}

fn active_path(root: &Path) -> PathBuf {
    root.join("CONSTITUTION.md")
}

fn index_path(root: &Path) -> PathBuf {
    root.join("index.json")
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn load_index(root: &Path) -> Result<ConstitutionIndex, String> {
    let p = index_path(root);
    if !p.exists() {
        return Ok(ConstitutionIndex::default());
    }
    let bytes = std::fs::read(&p).map_err(|_| "failed to read constitution index".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "corrupt constitution index".to_string())
}

fn save_index(root: &Path, idx: &ConstitutionIndex) -> Result<(), String> {
    let bytes =
        serde_json::to_vec_pretty(idx).map_err(|_| "failed to serialize index".to_string())?;
    atomic_write(&index_path(root), &bytes).map_err(|_| "failed to write index".to_string())
}

fn json_resp(status: StatusCode, body: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn err(status: StatusCode, message: &str) -> Response<Body> {
    json_resp(status, &json!({ "error": message }))
}

fn hash_mismatch() -> Response<Body> {
    json_resp(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({
            "error": "constitution integrity mismatch",
            "code": "HASH_MISMATCH",
        }),
    )
}

pub async fn serve(
    app: &Arc<App>,
    _conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    let (parts, req_body) = req.into_parts();
    let creds = creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = now_ms();
    let gatepath = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gatepath, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rej)) => return rej.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };

    let is_admin = matches!(id.user.role, server_auth::Role::Admin);
    let Some(root) = dir_root(app) else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "constitution storage unavailable",
        );
    };
    let path = path.as_str();

    if path == "/api/constitution" {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let Some(active_seq) = idx.active_seq else {
            return json_resp(
                StatusCode::OK,
                &json!({ "active": Value::Null, "readOnly": !is_admin }),
            );
        };
        let Some(entry) = idx.versions.iter().find(|v| v.seq == active_seq) else {
            return hash_mismatch();
        };
        let bytes = match std::fs::read(active_path(&root)) {
            Ok(b) => b,
            Err(_) => return hash_mismatch(),
        };
        if sha256_hex(&bytes) != entry.sha256 {
            return hash_mismatch();
        }
        let content = String::from_utf8_lossy(&bytes).into_owned();
        return json_resp(
            StatusCode::OK,
            &json!({
                "active": {
                    "seq": entry.seq,
                    "sha256": entry.sha256,
                    "content": content,
                    "authorId": entry.author_id,
                    "createdAt": entry.created_at,
                    "summary": entry.summary,
                },
                "readOnly": !is_admin,
            }),
        );
    }

    // All /api/admin/constitution* routes require Admin role.
    if !is_admin {
        return err(StatusCode::FORBIDDEN, "Administrator access required.");
    }

    if path == "/api/admin/constitution/history" {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let versions: Vec<Value> = idx
            .versions
            .iter()
            .map(|v| {
                json!({
                    "seq": v.seq,
                    "sha256": v.sha256,
                    "authorId": v.author_id,
                    "createdAt": v.created_at,
                    "summary": v.summary,
                    "active": idx.active_seq == Some(v.seq),
                })
            })
            .collect();
        return json_resp(
            StatusCode::OK,
            &json!({ "activeSeq": idx.active_seq, "versions": versions }),
        );
    }

    let body = match to_bytes(req_body, MAX_CONTENT_BYTES + 4096).await {
        Ok(b) => b,
        Err(_) => return err(StatusCode::PAYLOAD_TOO_LARGE, "body too large"),
    };

    if path == "/api/admin/constitution" {
        if parts.method != Method::PUT {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let parsed: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return err(StatusCode::BAD_REQUEST, "invalid JSON body"),
        };
        let Some(content) = parsed.get("content").and_then(Value::as_str) else {
            return err(StatusCode::BAD_REQUEST, "content string required");
        };
        if content.trim().is_empty() || content.len() > MAX_CONTENT_BYTES {
            return err(StatusCode::BAD_REQUEST, "content out of bounds");
        }
        let summary: String = parsed
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .chars()
            .take(MAX_SUMMARY_CHARS)
            .collect();

        let mut idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let seq = idx.versions.iter().map(|v| v.seq).max().unwrap_or(0) + 1;
        let sha = sha256_hex(content.as_bytes());
        let short = &sha[..12.min(sha.len())];
        let filename = format!("{seq}-{short}.md");
        if atomic_write(&versions_dir(&root).join(&filename), content.as_bytes()).is_err()
            || atomic_write(&active_path(&root), content.as_bytes()).is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to persist constitution",
            );
        }
        idx.versions.push(VersionEntry {
            seq,
            sha256: sha.clone(),
            author_id: id.user.id.clone(),
            created_at: now,
            summary: summary.clone(),
            filename,
        });
        idx.active_seq = Some(seq);
        if let Err(m) = save_index(&root, &idx) {
            return err(StatusCode::INTERNAL_SERVER_ERROR, &m);
        }
        eprintln!(
            "[audit] constitution.write user_id={} seq={} sha256={}",
            id.user.id, seq, sha
        );
        return json_resp(
            StatusCode::OK,
            &json!({
                "seq": seq,
                "sha256": sha,
                "createdAt": now,
                "summary": summary,
            }),
        );
    }

    if path == "/api/admin/constitution/rollback" {
        if parts.method != Method::POST {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        let parsed: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return err(StatusCode::BAD_REQUEST, "invalid JSON body"),
        };
        let Some(target_seq) = parsed.get("seq").and_then(Value::as_u64) else {
            return err(StatusCode::BAD_REQUEST, "seq integer required");
        };
        let mut idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let Some(entry) = idx.versions.iter().find(|v| v.seq == target_seq).cloned() else {
            return err(StatusCode::NOT_FOUND, "constitution version not found");
        };
        let bytes = match std::fs::read(versions_dir(&root).join(&entry.filename)) {
            Ok(b) => b,
            Err(_) => return hash_mismatch(),
        };
        if sha256_hex(&bytes) != entry.sha256 {
            return hash_mismatch();
        }
        if atomic_write(&active_path(&root), &bytes).is_err() {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to restore constitution",
            );
        }
        idx.active_seq = Some(entry.seq);
        if let Err(m) = save_index(&root, &idx) {
            return err(StatusCode::INTERNAL_SERVER_ERROR, &m);
        }
        eprintln!(
            "[audit] constitution.rollback user_id={} seq={} sha256={}",
            id.user.id, entry.seq, entry.sha256
        );
        return json_resp(
            StatusCode::OK,
            &json!({
                "seq": entry.seq,
                "sha256": entry.sha256,
                "rolledBack": true,
            }),
        );
    }

    err(StatusCode::NOT_FOUND, "not found")
}
