//! Versioned, SHA-256 hash-pinned Core Constitution storage and role-gated routes.
//!
//!   GET  /api/constitution                 — any signed-in user (members read-only)
//!   PUT  /api/admin/constitution           — admin cookie session only (audited; a request with an Authorization header is refused)
//!   GET  /api/admin/constitution/history         — admin only
//!   GET  /api/admin/constitution/versions/{seq}  — admin cookie session only (hash-verified)
//!   POST /api/admin/constitution/rollback  — admin cookie session only (audited, hash-verified)

use crate::identity::{self, creds_of, now_ms};
use crate::App;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_CONTENT_BYTES: usize = 128 * 1024;
const MAX_SUMMARY_CHARS: usize = 200;

/// One writer at a time across load index -> write -> save index, for PUT and rollback alike (two writers
/// would otherwise take the same `seq`, and one version would vanish).
static WRITE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Makes every temp file name unique, so two writers never share one.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const VERSIONS_PREFIX: &str = "/api/admin/constitution/versions/";

fn version_segment(path: &str) -> Option<&str> {
    let seg = path.strip_prefix(VERSIONS_PREFIX)?;
    (!seg.is_empty() && !seg.contains('/')).then_some(seg)
}

pub fn owns(path: &str) -> bool {
    matches!(
        path,
        "/api/constitution"
            | "/api/admin/constitution"
            | "/api/admin/constitution/history"
            | "/api/admin/constitution/rollback"
    ) || version_segment(path).is_some()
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

/// A change of the active version that is not a new write (a rollback): who and when, kept in the index.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EventEntry {
    kind: String,
    seq: u64,
    by: String,
    at: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ConstitutionIndex {
    active_seq: Option<u64>,
    versions: Vec<VersionEntry>,
    #[serde(default)]
    events: Vec<EventEntry>,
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
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        // The bytes are on disk before the rename makes them the file.
        f.sync_all()
    })();
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // And the rename itself is on disk.
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// The version `entry` names, read from its pinned file (never overwritten) and checked against its hash.
fn read_pinned(root: &Path, entry: &VersionEntry) -> Option<Vec<u8>> {
    let bytes = std::fs::read(versions_dir(root).join(&entry.filename)).ok()?;
    (sha256_hex(&bytes) == entry.sha256).then_some(bytes)
}

/// `CONSTITUTION.md` is a derived copy of the active version, written after the index names it. A failure here
/// loses nothing: reads come from the pinned file.
fn write_derived(root: &Path, bytes: &[u8]) {
    if atomic_write(&active_path(root), bytes).is_err() {
        eprintln!("[constitution] derived CONSTITUTION.md copy not written");
    }
}

fn load_index(root: &Path) -> Result<ConstitutionIndex, String> {
    let p = index_path(root);
    if !p.exists() {
        return Ok(ConstitutionIndex::default());
    }
    let bytes = std::fs::read(&p).map_err(|_| "failed to read constitution index".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "corrupt constitution index".to_string())
}

/// Test hook: the roots whose next index saves fail (a write that reached the version file but not the index).
#[doc(hidden)]
pub static FAIL_INDEX_SAVE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn save_index(root: &Path, idx: &ConstitutionIndex) -> Result<(), String> {
    if FAIL_INDEX_SAVE
        .lock()
        .is_ok_and(|v| v.iter().any(|r| r == root))
    {
        return Err("failed to write index".to_string());
    }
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
        let Some(bytes) = read_pinned(&root, entry) else {
            return hash_mismatch();
        };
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
    // ... and a signed-in cookie session: a token (service or device) is never enough for these routes.
    if parts.headers.contains_key(header::AUTHORIZATION) {
        return err(
            StatusCode::FORBIDDEN,
            "These routes need a signed-in cookie session.",
        );
    }

    if let Some(raw_seq) = version_segment(path) {
        if parts.method != Method::GET {
            return err(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        }
        if raw_seq.starts_with('0') || !raw_seq.bytes().all(|b| b.is_ascii_digit()) {
            return err(StatusCode::BAD_REQUEST, "invalid version sequence");
        }
        let Ok(target_seq) = raw_seq.parse::<u64>() else {
            return err(StatusCode::BAD_REQUEST, "invalid version sequence");
        };
        if target_seq == 0 {
            return err(StatusCode::BAD_REQUEST, "invalid version sequence");
        }
        let idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let Some(entry) = idx.versions.iter().find(|v| v.seq == target_seq) else {
            return err(StatusCode::NOT_FOUND, "constitution version not found");
        };
        let Some(bytes) = read_pinned(&root, entry) else {
            return hash_mismatch();
        };
        let content = String::from_utf8_lossy(&bytes).into_owned();
        return json_resp(
            StatusCode::OK,
            &json!({
                "seq": entry.seq,
                "sha256": entry.sha256,
                "content": content,
                "authorId": entry.author_id,
                "createdAt": entry.created_at,
                "summary": entry.summary,
                "active": idx.active_seq == Some(entry.seq),
            }),
        );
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
            &json!({
                "activeSeq": idx.active_seq,
                "versions": versions,
                "events": idx.events.iter().map(|e| json!({
                    "kind": e.kind, "seq": e.seq, "by": e.by, "at": e.at,
                })).collect::<Vec<_>>(),
            }),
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

        let _write = WRITE_LOCK.lock().await;
        let mut idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let seq = idx.versions.iter().map(|v| v.seq).max().unwrap_or(0) + 1;
        let sha = sha256_hex(content.as_bytes());
        let short = &sha[..12.min(sha.len())];
        let filename = format!("{seq}-{short}.md");
        let pinned = versions_dir(&root).join(&filename);
        if atomic_write(&pinned, content.as_bytes()).is_err() {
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
            // The index did not take it: the previous version stays the active one.
            let _ = std::fs::remove_file(&pinned);
            return err(StatusCode::INTERNAL_SERVER_ERROR, &m);
        }
        write_derived(&root, content.as_bytes());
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
        let _write = WRITE_LOCK.lock().await;
        let mut idx = match load_index(&root) {
            Ok(i) => i,
            Err(m) => return err(StatusCode::INTERNAL_SERVER_ERROR, &m),
        };
        let Some(entry) = idx.versions.iter().find(|v| v.seq == target_seq).cloned() else {
            return err(StatusCode::NOT_FOUND, "constitution version not found");
        };
        let Some(bytes) = read_pinned(&root, &entry) else {
            return hash_mismatch();
        };
        idx.active_seq = Some(entry.seq);
        idx.events.push(EventEntry {
            kind: "rollback".to_string(),
            seq: entry.seq,
            by: id.user.id.clone(),
            at: now,
        });
        if let Err(m) = save_index(&root, &idx) {
            return err(StatusCode::INTERNAL_SERVER_ERROR, &m);
        }
        write_derived(&root, &bytes);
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
