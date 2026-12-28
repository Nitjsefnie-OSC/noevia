//! "Novie can use the Diary": one owner switch in front of a persistent grant.
//!
//! - The owner turns it on and off from a signed-in browser session (`/novie-switch*` on Surface A).
//!   No secret is in any of those replies.
//! - The Mac's bridge collects the grant itself: `POST …/switch/pickup` on Surface B, with the
//!   service token it already has and a public key whose private half stays in that Mac's Secure
//!   Enclave. The first key wins. The same key may collect again (a lost reply must not lock Novie
//!   out), which replaces the previous bearer; another key never can.
//! - A grant collected this way works only together with a signature by that key over each single
//!   request ([`check_proof`]), so a copied grant or service token is useless elsewhere.
//! - Turning the switch off removes the grant from the ledger under the same lock every read checks
//!   again before it answers, so it also stops a read already running.

use super::*;
use p256::ecdsa::{signature::Verifier as _, Signature, VerifyingKey};

/// The Hermes session every read under the switch carries. Fixed: the switch is for Novie, not for
/// one of her threads.
pub const SWITCH_SESSION_ID: &str = "novie-diary-switch";
/// `v1.<unix ms>.<nonce>.<base64url DER signature>` over one request, or `v2.…`, which signs the
/// chat number in [`CHAT_ID_HEADER`] as well.
pub const PROOF_HEADER: &str = "x-noevia-grant-proof";
/// Which of Novie's chats asks. Believed only when a v2 proof signs it.
pub const CHAT_ID_HEADER: &str = "x-novie-chat-id";
/// Who on the Mac asked, as the bridge there saw it. A label for the audit log, never a credential.
pub const CALLER_HEADER: &str = "x-noevia-caller";
/// The server's clock, on a refusal for a proof made too long ago or ahead of time.
const SERVER_TIME_HEADER: &str = "x-noevia-server-time-ms";
/// How far a proof's time may be from the server's.
pub const PROOF_WINDOW_MS: i64 = 60_000;
/// An uncompressed P-256 point.
const PUBLIC_KEY_BYTES: usize = 65;

/// The switch as stored beside the grants it hands out (`hermes-diary-owner-grants.json`).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NovieSwitch {
    /// The one service token that may collect and use the grant.
    pub(super) token_id: String,
    pub(super) enabled_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) grant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) collected_at_ms: Option<i64>,
}

impl NovieSwitch {
    pub(super) fn is_valid(&self) -> bool {
        is_lower_hex_len(&self.token_id, 32)
            && self.enabled_at_ms > 0
            && self.grant_id.is_some() == self.collected_at_ms.is_some()
            && self.grant_id.as_deref().is_none_or(is_safe_ascii_id)
    }
}

type Refused = (StatusCode, &'static str);

fn unavailable(code: &'static str) -> Refused {
    (StatusCode::SERVICE_UNAVAILABLE, code)
}

fn error(status: StatusCode, code: &str) -> Response<Body> {
    no_store_json(status, json!({ "error": code }))
}

// ── keys and proofs ──

fn decode_key(b64: &str) -> Option<VerifyingKey> {
    let bytes = URL_SAFE_NO_PAD.decode(b64).ok()?;
    if bytes.len() != PUBLIC_KEY_BYTES {
        return None;
    }
    VerifyingKey::from_sec1_bytes(&bytes).ok()
}

pub(super) fn is_device_key(b64: &str) -> bool {
    decode_key(b64).is_some()
}

/// What the owner compares, if they ever need to: 16 hex digits of the key's SHA-256.
fn fingerprint(b64: &str) -> Option<String> {
    let hex = hex_encode(&sha256_bytes(&URL_SAFE_NO_PAD.decode(b64).ok()?));
    let groups: Vec<&str> = [0, 4, 8, 12]
        .into_iter()
        .filter_map(|at| hex.get(at..at + 4))
        .collect();
    Some(groups.join("-"))
}

fn signed_by(key: &VerifyingKey, message: &str, signature: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(signature)
        .ok()
        .and_then(|der| Signature::from_der(&der).ok())
        .is_some_and(|sig| key.verify(message.as_bytes(), &sig).is_ok())
}

fn is_nonce(s: &str) -> bool {
    (16..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// The text a request proof signs. Method, target, body and bearer are all in it, so a proof is
/// good for exactly one request.
pub fn proof_message(
    method: &str,
    target: &str,
    at_ms: i64,
    nonce: &str,
    body: &[u8],
    bearer: &str,
) -> String {
    format!(
        "noevia-diary-proof-v1\n{method}\n{target}\n{at_ms}\n{nonce}\n{}\n{}",
        hex_encode(&sha256_bytes(body)),
        hex_encode(&sha256_bytes(bearer.as_bytes()))
    )
}

/// The text a v2 proof signs: the same parts, and the chat number on a line of its own after the
/// nonce.
pub fn proof_message_v2(
    method: &str,
    target: &str,
    at_ms: i64,
    nonce: &str,
    chat_id: &str,
    body: &[u8],
    bearer: &str,
) -> String {
    format!(
        "noevia-diary-proof-v2\n{method}\n{target}\n{at_ms}\n{nonce}\n{chat_id}\n{}\n{}",
        hex_encode(&sha256_bytes(body)),
        hex_encode(&sha256_bytes(bearer.as_bytes()))
    )
}

/// The text a pickup signs: the key speaks for this service token, now.
pub fn pickup_message(service_token: &str, public_key: &str, at_ms: i64, nonce: &str) -> String {
    format!(
        "noevia-diary-pickup-v1\n{}\n{public_key}\n{at_ms}\n{nonce}",
        hex_encode(&sha256_bytes(service_token.as_bytes()))
    )
}

/// Takes a nonce once. The signature is checked first, so only the grant's own key can add to the
/// list, one request at a time, and an entry goes when its time has passed.
fn take_nonce(app: &App, scope: &str, at_ms: i64, nonce: &str, now_ms: i64) -> bool {
    let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() else {
        return false;
    };
    let seen = guard.proof_nonces.entry(scope.to_owned()).or_default();
    seen.retain(|(at, _)| (now_ms - at).abs() <= PROOF_WINDOW_MS);
    if seen.iter().any(|(_, n)| n == nonce) {
        return false;
    }
    seen.push_back((at_ms, nonce.to_owned()));
    true
}

/// Checks the signature a key-bound grant needs on every request. Answers with the chat number the
/// signature covers: `None` for a v1 proof, and for a grant without a key, which signs nothing.
pub(super) fn check_proof(
    app: &App,
    grant: &PersistentGrant,
    parts: &axum::http::request::Parts,
    body: &[u8],
    bearer: &str,
    now_ms: i64,
) -> Result<Option<String>, &'static str> {
    let Some(key) = grant.device_key.as_deref() else {
        return Ok(None);
    };
    let mut headers = parts.headers.get_all(PROOF_HEADER).iter();
    let (Some(header), None) = (headers.next(), headers.next()) else {
        return Err("grant_proof_required");
    };
    let fields: Vec<&str> = header.to_str().unwrap_or_default().split('.').collect();
    let [version, at, nonce, signature] = fields.as_slice() else {
        return Err("grant_proof_invalid");
    };
    let mut chat_headers = parts.headers.get_all(CHAT_ID_HEADER).iter();
    let chat_id = match (*version, chat_headers.next(), chat_headers.next()) {
        ("v1", None, None) => None,
        ("v2", Some(id), None) => Some(
            id.to_str()
                .ok()
                .filter(|id| is_safe_ascii_id(id))
                .ok_or("grant_proof_invalid")?,
        ),
        // Among them a number beside a v1 proof: nobody signed it.
        _ => return Err("grant_proof_invalid"),
    };
    let at_ms: i64 = at.parse().map_err(|_| "grant_proof_invalid")?;
    let key = decode_key(key).ok_or("grant_proof_invalid")?;
    let target = parts
        .uri
        .path_and_query()
        .map_or_else(|| parts.uri.path(), |pq| pq.as_str());
    let method = parts.method.as_str();
    let message = match chat_id {
        None => proof_message(method, target, at_ms, nonce, body, bearer),
        Some(id) => proof_message_v2(method, target, at_ms, nonce, id, body, bearer),
    };
    if !is_nonce(nonce) || !signed_by(&key, &message, signature) {
        return Err("grant_proof_invalid");
    }
    if (now_ms.saturating_sub(at_ms)).abs() > PROOF_WINDOW_MS {
        return Err("grant_proof_stale");
    }
    if !take_nonce(app, &grant.grant_id, at_ms, nonce, now_ms) {
        return Err("grant_proof_replayed");
    }
    Ok(chat_id.map(str::to_owned))
}

/// Tells a caller with a wrong clock what time it is here, so it can sign again.
pub(super) fn with_server_time(mut res: Response<Body>) -> Response<Body> {
    if let Ok(v) = HeaderValue::from_str(&identity::now_ms().to_string()) {
        res.headers_mut().insert(SERVER_TIME_HEADER, v);
    }
    res
}

/// The caller label for the audit log, reduced to harmless characters.
pub(super) fn caller_label(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(CALLER_HEADER)?.to_str().ok()?;
    let label: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " ._:/=()-".contains(*c))
        .take(160)
        .collect();
    (!label.trim().is_empty()).then_some(label)
}

// ── the switch ──

#[derive(Clone)]
struct Candidate {
    id: String,
    label: String,
}

/// The account's live service tokens whose only scope is `inference:local`.
fn candidates(app: &App, uid: &str) -> Result<Vec<Candidate>, Refused> {
    let store = app
        .identity
        .store_blocking()
        .map_err(|_| unavailable("auth_store_unavailable"))?;
    let sql = format!(
        "SELECT device_grants.id, device_grants.client_name FROM device_grants
         WHERE device_grants.user_id=?1 AND {} ORDER BY device_grants.id",
        server_auth::service::REAL_GRANT_SQL
    );
    let rows: Vec<(String, String)> = store
        .read(|r| r.rows(&sql, [uid], |row| Ok((row.get(0)?, row.get(1)?))))
        .map_err(|_| unavailable("auth_store_unavailable"))?;
    let mut out = Vec::new();
    for (id, name) in rows {
        let usable = check_grant_service_token(app, uid, &id, true)
            .map_err(|()| unavailable("auth_store_unavailable"))?
            .is_ok();
        let parsed = server_auth::service::parse_client_name(&name);
        if let (true, Some(parsed)) = (usable, parsed) {
            out.push(Candidate {
                id,
                label: sanitize_label_snapshot(&parsed.label),
            });
        }
    }
    Ok(out)
}

/// Why the switch cannot be turned on, if it cannot.
fn not_offered(app: &App, candidates: &[Candidate]) -> Option<&'static str> {
    if !app.config.diary_persistent_grant {
        return Some("persistent_grant_disabled");
    }
    // Under the whole-account lock a grant that never ends would block the owner's own work for good.
    if app.hermes_diary_bridge.scope_mode() != TaintScopeMode::Token {
        return Some("per_token_lock_disabled");
    }
    candidates.is_empty().then_some("no_service_token")
}

/// `GET /novie-switch`'s body. Callers hold the bridge's I/O lock.
fn view(app: &App, uid: &str) -> Result<Value, Refused> {
    let tokens = candidates(app, uid)?;
    let why = not_offered(app, &tokens);
    let file = load_persistent_grants(app, uid).map_err(unavailable)?;
    // A deleted token ends the switch with it.
    let on = file.novie_switch.as_ref().and_then(|s| {
        let token = tokens.iter().find(|t| t.id == s.token_id)?;
        Some((s, token))
    });
    let grant = on.and_then(|(s, _)| {
        let id = s.grant_id.as_deref()?;
        file.grants.iter().find(|g| g.grant_id == id)
    });
    let locks = app.config.data_dir.as_deref().map_or(Ok(None), |dir| {
        load_persisted_taint_store(dir, uid, app.hermes_diary_bridge.scope_mode())
    });
    let jobs_paused = match &locks {
        Ok(store) => store.as_ref().is_some_and(LoadedTaintStore::pauses_jobs),
        Err(()) => true,
    };
    let last_read = on.and_then(|(s, _)| {
        let read = locks
            .ok()
            .flatten()?
            .tokens
            .get(&s.token_id)?
            .last_read_at_ms;
        (read >= s.enabled_at_ms).then_some(read)
    });
    let named = |t: &Candidate| json!({ "id": t.id, "label": t.label });
    Ok(json!({
        "available": why.is_none(),
        "unavailableReason": why,
        "enabled": on.is_some(),
        "state": match (on, grant) {
            (None, _) => "off",
            (Some(_), None) => "waiting_for_mac",
            (Some(_), Some(_)) => "on",
        },
        "serviceToken": on.map(|(_, t)| named(t)),
        "candidateTokens": tokens.iter().map(named).collect::<Vec<_>>(),
        "enabledAtMs": on.map(|(s, _)| s.enabled_at_ms),
        "collectedAtMs": grant.and(on).and_then(|(s, _)| s.collected_at_ms),
        "lastReadAtMs": last_read,
        "jobsPaused": jobs_paused,
        "deviceKeyFingerprint": grant
            .and_then(|g| g.device_key.as_deref())
            .and_then(fingerprint),
    }))
}

pub(super) struct Event {
    kind: &'static str,
    grant_id: Option<String>,
    token_id: Option<String>,
    detail: Option<String>,
}

fn write_events(app: &App, uid: &str, ip: IpAddr, class: &str, events: Vec<Event>) {
    for e in events {
        record_audit(
            app,
            AuditEntry {
                id: random_uuid_v4(),
                ts_utc: now_utc_iso(),
                user_id: uid.to_owned(),
                grant_id: e.grant_id,
                hermes_session_id: None,
                event_type: e.kind.to_owned(),
                operation: "novie_switch".to_owned(),
                scope_summary: e.detail,
                entries_returned: 0,
                bytes_returned: 0,
                model_id: None,
                provider_class: class.to_owned(),
                decision: "allow".to_owned(),
                deny_reason: None,
                source_ip: ip.to_string(),
                token_id: e.token_id,
                lineage_hash_prefix: None,
                caller: None,
                taint_scope_mode: Some(app.hermes_diary_bridge.scope_mode().as_str().to_owned()),
                chat_number_came: None,
            },
        );
    }
}

/// Runs one locked ledger operation off the async threads and answers with the switch as it is now.
/// What `op` did is logged also when it then failed.
async fn locked<F>(app: &Arc<App>, uid: &str, ip: IpAddr, op: F) -> Response<Body>
where
    F: FnOnce(&App, &str, &mut Vec<Event>) -> Result<(), Refused> + Send + 'static,
{
    let (app_op, uid_op) = (Arc::clone(app), uid.to_owned());
    let (events, shown) = tokio::task::spawn_blocking(move || {
        let mut events = Vec::new();
        let Ok(_lock) = app_op.hermes_diary_bridge.io_lock.lock() else {
            return (events, Err(unavailable("state_unavailable")));
        };
        events.extend(end_without_token(&app_op, &uid_op));
        let done = op(&app_op, &uid_op, &mut events);
        (events, done.and_then(|()| view(&app_op, &uid_op)))
    })
    .await
    .unwrap_or((Vec::new(), Err(unavailable("state_unavailable"))));
    write_events(app, uid, ip, "owner", events);
    match shown {
        Ok(body) => no_store_json(StatusCode::OK, body),
        Err((status, code)) => error(status, code),
    }
}

pub(super) async fn status(app: &Arc<App>, uid: &str, ip: IpAddr) -> Response<Body> {
    locked(app, uid, ip, |_, _, _| Ok(())).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EnableReq {
    confirmed: bool,
    service_token_id: Option<String>,
}

pub(super) async fn enable(app: &Arc<App>, uid: &str, ip: IpAddr, body: Body) -> Response<Body> {
    let bytes = match read_bounded_body(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Ok(req) = serde_json::from_slice::<EnableReq>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "invalid_switch_request");
    };
    if !req.confirmed {
        return error(StatusCode::BAD_REQUEST, "owner_confirmation_required");
    }
    if req
        .service_token_id
        .as_deref()
        .is_some_and(|t| !is_lower_hex_len(t, 32))
    {
        return error(StatusCode::BAD_REQUEST, "invalid_service_token_id");
    }
    locked(app, uid, ip, move |app, uid, events| {
        let tokens = candidates(app, uid)?;
        match not_offered(app, &tokens) {
            Some("no_service_token") if req.service_token_id.is_none() => {
                return Err((StatusCode::CONFLICT, "no_service_token"));
            }
            None | Some("no_service_token") => {}
            Some(why) => return Err((StatusCode::FORBIDDEN, why)),
        }
        let mut file = live_persistent_grants(app, uid).map_err(unavailable)?;
        if file.novie_switch.is_some() {
            return Ok(());
        }
        let token_id = match (req.service_token_id, tokens.as_slice()) {
            (Some(id), _) => {
                check_grant_service_token(app, uid, &id, true)
                    .map_err(|()| unavailable("auth_store_unavailable"))?
                    .map_err(|code| (StatusCode::BAD_REQUEST, code))?;
                id
            }
            (None, [only]) => only.id.clone(),
            (None, _) => return Err((StatusCode::CONFLICT, "service_token_choice_required")),
        };
        file.novie_switch = Some(NovieSwitch {
            token_id: token_id.clone(),
            enabled_at_ms: identity::now_ms(),
            grant_id: None,
            collected_at_ms: None,
        });
        store_persistent_grants(app, uid, &file).map_err(unavailable)?;
        events.push(Event {
            kind: "novie_switch_on",
            grant_id: None,
            token_id: Some(token_id),
            detail: None,
        });
        Ok(())
    })
    .await
}

/// Off, at once, whatever the deployment switches say: every timed unlock of the switch's token ends,
/// then the grant leaves the ledger. A ledger that cannot be read names no token, so then every timed
/// unlock of the account ends; its lasting grants cannot be used in that state anyway.
pub(super) async fn disable(app: &Arc<App>, uid: &str, ip: IpAddr, body: Body) -> Response<Body> {
    if let Err(r) = read_bounded_body(body).await {
        return *r;
    }
    locked(app, uid, ip, |app, uid, events| {
        let loaded = load_persistent_grants(app, uid);
        let token = match &loaded {
            Ok(file) => match &file.novie_switch {
                Some(switch) => Some(switch.token_id.clone()),
                None => return Ok(()),
            },
            Err(_) => None,
        };
        end_timed_unlocks(app, uid, token.as_deref(), events)?;
        let mut file = loaded.map_err(unavailable)?;
        let Some(switch) = file.novie_switch.take() else {
            return Ok(());
        };
        let (ended, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut file.grants)
            .into_iter()
            .partition(|g| g.token_id == switch.token_id);
        file.grants = kept;
        store_persistent_grants(app, uid, &file).map_err(unavailable)?;
        let event = |kind, grant_id| Event {
            kind,
            grant_id,
            token_id: Some(switch.token_id.clone()),
            detail: None,
        };
        events.push(event("novie_switch_off", switch.grant_id.clone()));
        for grant in ended {
            events.push(event("persistent_revoke", Some(grant.grant_id)));
        }
        release_jobs(app, uid, &switch.token_id);
        Ok(())
    })
    .await
}

/// Deleting the switch's service token ends the switch too. This takes it out of the ledger and lets the
/// paused jobs go on, the next time the owner's screen asks. Callers hold the bridge's I/O lock.
pub(super) fn end_without_token(app: &App, uid: &str) -> Option<Event> {
    let mut file = load_persistent_grants(app, uid).ok()?;
    let token_id = file.novie_switch.as_ref()?.token_id.clone();
    if check_grant_service_token(app, uid, &token_id, true)
        .ok()?
        .is_ok()
    {
        return None;
    }
    let switch = file.novie_switch.take()?;
    file.grants.retain(|g| g.token_id != token_id);
    store_persistent_grants(app, uid, &file).ok()?;
    release_jobs(app, uid, &token_id);
    Some(Event {
        kind: "novie_switch_off",
        grant_id: switch.grant_id,
        token_id: Some(token_id),
        detail: Some("service_token_gone".to_owned()),
    })
}

/// Ends the account's timed unlocks: those of `token_id`, or all of them.
fn end_timed_unlocks(
    app: &App,
    uid: &str,
    token_id: Option<&str>,
    events: &mut Vec<Event>,
) -> Result<(), Refused> {
    let mut guard = app
        .hermes_diary_bridge
        .inner
        .lock()
        .map_err(|_| unavailable("state_unavailable"))?;
    let now_ms = identity::now_ms();
    for g in guard.grants.values_mut().filter(|g| {
        g.user_id == uid
            && g.revoked_at_ms.is_none()
            && token_id.is_none_or(|id| g.service_token_id.as_deref() == Some(id))
    }) {
        g.revoked_at_ms = Some(now_ms);
        events.push(Event {
            kind: "revoke",
            grant_id: Some(g.gid.clone()),
            token_id: g.service_token_id.clone(),
            detail: None,
        });
    }
    Ok(())
}

/// Lets jobs without a caller go on once the owner has turned the switch off. The token keeps its
/// own lock. Callers hold the bridge's I/O lock and have ended the access already; if the lock
/// file cannot be written the jobs stay paused, which `jobsPaused` says, until the lock is cleared.
pub(super) fn release_jobs(app: &App, uid: &str, token_id: &str) {
    let (Some(dir), mode) = (
        app.config.data_dir.as_deref(),
        app.hermes_diary_bridge.scope_mode(),
    ) else {
        return;
    };
    let Ok(Some(mut store)) = load_persisted_taint_store(dir, uid, mode) else {
        return;
    };
    if store.source_version != Some(4) {
        return;
    }
    store.release_jobs(token_id, identity::now_ms());
    let written = store
        .file_bytes(true)
        .is_ok_and(|(_, bytes)| write_taint_file(dir, uid, mode, &bytes).is_ok());
    if !written {
        eprintln!("noevia-server: Diary switch off, but background jobs stay paused (lock file not written)");
        return;
    }
    if let Ok(mut guard) = app.hermes_diary_bridge.inner.lock() {
        guard
            .tainted_tenants
            .insert(uid.to_owned(), store.summary_record());
        guard.tainted_stores.insert(uid.to_owned(), store);
    }
}

// ── his chats that used the Diary, read through her door into Noevia (novie_door.rs) ──

/// The grant behind the switch while it is on and collected. Callers hold the bridge's I/O lock.
fn switch_grant(app: &App, uid: &str) -> Result<Option<PersistentGrant>, &'static str> {
    if app.config.hermes_diary_bridge.is_none()
        || !app.config.diary_persistent_grant
        || app.hermes_diary_bridge.scope_mode() != TaintScopeMode::Token
    {
        return Ok(None);
    }
    let file = live_persistent_grants(app, uid)?;
    Ok(file.novie_switch.and_then(|s| {
        let id = s.grant_id?;
        file.grants.into_iter().find(|g| g.grant_id == id)
    }))
}

async fn current_grant(app: &Arc<App>, uid: &str) -> Option<PersistentGrant> {
    if !matches!(
        check_live_account_eligibility(app, uid).await,
        AccountEligibility::Eligible(_)
    ) {
        return None;
    }
    let (app, uid) = (Arc::clone(app), uid.to_owned());
    tokio::task::spawn_blocking(move || {
        let _lock = app.hermes_diary_bridge.io_lock.lock().ok()?;
        switch_grant(&app, &uid).ok()?
    })
    .await
    .ok()
    .flatten()
}

/// Whether she may read a chat that used the Diary: the switch is on, now. Anything unclear is a no.
pub(crate) async fn chats_open(app: &Arc<App>, uid: &str) -> bool {
    current_grant(app, uid).await.is_some()
}

/// Before the text of such a chat leaves: it counts as a read under the switch, so her model key gets
/// the same lock, and the log the same line, as when she reads a day. `Err`: hand out nothing.
pub(crate) async fn note_chat_read(
    app: &Arc<App>,
    uid: &str,
    ip: IpAddr,
    bytes: usize,
) -> Result<(), ()> {
    let grant = current_grant(app, uid).await.ok_or(())?;
    let payload = GrantPayload {
        v: 2,
        gid: grant.grant_id.clone(),
        uid: uid.to_owned(),
        sid: grant.session_id.clone(),
        scope: grant.scope.clone(),
        iat: grant.issued_at_ms,
        exp: 0,
        idle: 0,
        max_calls: 0,
        max_bytes: 0,
        nonce: String::new(),
    };
    record_tenant_taint(
        app,
        &payload,
        grant.token_hash,
        grant.token_id.clone(),
        "novie".to_owned(),
        // Which of her chats asks isn't known here, so every chat begun until now counts as one that read.
        None,
        identity::now_ms(),
    )
    .await
    .map_err(|_| ())?;
    let written = audit_written(
        app,
        AuditEntry {
            id: random_uuid_v4(),
            ts_utc: now_utc_iso(),
            user_id: uid.to_owned(),
            grant_id: Some(grant.grant_id),
            hermes_session_id: Some(grant.session_id),
            event_type: "read".to_owned(),
            operation: "read_chat".to_owned(),
            scope_summary: None,
            entries_returned: 1,
            bytes_returned: bytes,
            model_id: None,
            provider_class: "local".to_owned(),
            decision: "allow".to_owned(),
            deny_reason: None,
            source_ip: ip.to_string(),
            token_id: Some(grant.token_id),
            lineage_hash_prefix: None,
            caller: Some("noevia command".to_owned()),
            chat_number_came: Some(false),
            taint_scope_mode: Some(app.hermes_diary_bridge.scope_mode().as_str().to_owned()),
        },
    );
    written.then_some(()).ok_or(())
}

// ── the pickup (Surface B) ──

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PickupReq {
    public_key: String,
    timestamp_ms: i64,
    nonce: String,
    signature: String,
}

/// `POST …/switch/pickup`: the network checks of Surface B have passed; the service token is the
/// caller's only credential.
pub(super) async fn pickup(
    app: &Arc<App>,
    peer_ip: IpAddr,
    headers: &HeaderMap,
    body: Body,
) -> Response<Body> {
    if !app.config.diary_persistent_grant {
        return error(StatusCode::FORBIDDEN, "persistent_grant_disabled");
    }
    let ip = peer_ip.to_string();
    let locked_out = app
        .hermes_diary_bridge
        .inner
        .lock()
        .map(|mut g| {
            let bad = g.bad_tokens_by_ip.entry(ip.clone()).or_default();
            bad.retain(|t| t.elapsed() < RATE_WINDOW);
            bad.len() >= MAX_BAD_TOKENS_PER_MIN
        })
        .unwrap_or(true);
    if locked_out {
        return error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    let Some(bearer) = headers
        .get(SERVICE_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
    else {
        return error(StatusCode::UNAUTHORIZED, "service_token_required");
    };
    let now_ms = identity::now_ms();
    let (app_auth, token) = (Arc::clone(app), bearer.clone());
    let verified = tokio::task::spawn_blocking(move || {
        let denied = server_auth::service::ServiceTokenDenied::Unavailable;
        let store = app_auth.identity.store_blocking().map_err(|_| denied)?;
        let writer = app_auth.writes.writer().map_err(|_| denied)?;
        let scope = server_auth::service::Scope::Inference;
        server_auth::service::verify_service_bearer(&store, &writer, &token, scope, now_ms)
    })
    .await
    .unwrap_or(Err(server_auth::service::ServiceTokenDenied::Unavailable));
    let info = match verified {
        Ok(info) => info,
        Err(server_auth::service::ServiceTokenDenied::Unavailable) => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "auth_store_unavailable");
        }
        Err(_) => {
            if let Ok(mut g) = app.hermes_diary_bridge.inner.lock() {
                g.bad_tokens_by_ip
                    .entry(ip)
                    .or_default()
                    .push_back(Instant::now());
            }
            return error(StatusCode::UNAUTHORIZED, "service_token_invalid");
        }
    };
    if info.scopes != [server_auth::service::Scope::InferenceLocal] {
        return error(StatusCode::FORBIDDEN, "diary_token_not_single_scope");
    }
    if info.account_role != server_auth::Role::Admin {
        return error(StatusCode::FORBIDDEN, "account_not_eligible");
    }
    match check_live_account_eligibility(app, &info.user_id).await {
        AccountEligibility::Eligible(_) => {}
        AccountEligibility::Forbidden(code) => return error(StatusCode::FORBIDDEN, code),
        AccountEligibility::SetupPending => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "account_setup_pending");
        }
        AccountEligibility::Unavailable => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "diary_unavailable");
        }
    }
    let within_rate = app.hermes_diary_bridge.inner.lock().is_ok_and(|mut g| {
        let key = format!("pickup:{}", info.token_id);
        check_sliding_limit(
            &mut g.policy_hits_by_grant,
            &key,
            MAX_POLICY_PER_MIN,
            Instant::now(),
        )
    });
    if !within_rate {
        return error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }

    let bytes = match read_bounded_body(body).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Ok(req) = serde_json::from_slice::<PickupReq>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "invalid_pickup_request");
    };
    let Some(key) = decode_key(&req.public_key) else {
        return error(StatusCode::BAD_REQUEST, "invalid_pickup_request");
    };
    let message = pickup_message(&bearer, &req.public_key, req.timestamp_ms, &req.nonce);
    if !is_nonce(&req.nonce) || !signed_by(&key, &message, &req.signature) {
        return error(StatusCode::UNAUTHORIZED, "pickup_proof_invalid");
    }
    if now_ms.saturating_sub(req.timestamp_ms).abs() > PROOF_WINDOW_MS {
        return with_server_time(error(StatusCode::UNAUTHORIZED, "pickup_proof_stale"));
    }
    let nonce_scope = format!("pickup:{}", info.token_id);
    if !take_nonce(app, &nonce_scope, req.timestamp_ms, &req.nonce, now_ms) {
        return error(StatusCode::UNAUTHORIZED, "pickup_proof_replayed");
    }

    let (app_io, token_id, public_key) = (Arc::clone(app), info.token_id, req.public_key);
    let uid = info.user_id.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _lock = app_io
            .hermes_diary_bridge
            .io_lock
            .lock()
            .map_err(|_| unavailable("state_unavailable"))?;
        hand_out(&app_io, &uid, &token_id, &public_key)
    })
    .await
    .unwrap_or(Err(unavailable("state_unavailable")));
    match done {
        Ok((events, reply)) => {
            write_events(app, &info.user_id, peer_ip, "local", events);
            no_store_json(StatusCode::OK, reply)
        }
        Err((status, code)) => error(status, code),
    }
}

/// Makes the grant for `public_key`. Callers hold the bridge's I/O lock.
fn hand_out(
    app: &App,
    uid: &str,
    token_id: &str,
    public_key: &str,
) -> Result<(Vec<Event>, Value), Refused> {
    let mut file = live_persistent_grants(app, uid).map_err(unavailable)?;
    let Some(mut switch) = file.novie_switch.clone().filter(|s| s.token_id == token_id) else {
        return Err((StatusCode::CONFLICT, "novie_switch_off"));
    };
    let before = switch
        .grant_id
        .as_deref()
        .and_then(|id| file.grants.iter().find(|g| g.grant_id == id))
        .cloned();
    if before
        .as_ref()
        .is_some_and(|g| g.device_key.as_deref() != Some(public_key))
    {
        return Err((StatusCode::CONFLICT, "grant_already_collected"));
    }
    let now_ms = identity::now_ms();
    let scope = validate_scopes(None).map_err(|code| (StatusCode::INTERNAL_SERVER_ERROR, code))?;
    let grant_id = before
        .as_ref()
        .map_or_else(random_uuid_v4, |g| g.grant_id.clone());
    let payload = GrantPayload {
        v: 2,
        gid: grant_id.clone(),
        uid: uid.to_owned(),
        sid: SWITCH_SESSION_ID.to_owned(),
        scope: scope.clone(),
        iat: now_ms,
        exp: 0,
        idle: 0,
        max_calls: MAX_CALLS_PER_GRANT,
        max_bytes: MAX_BYTES_PER_GRANT,
        nonce: random_b64url_16(),
    };
    let key = load_grant_key(app).map_err(|_| unavailable("bridge_key_unavailable"))?;
    let bearer = sign_grant(&key, &payload)
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "grant_sign_failed"))?;
    let mut events = Vec::new();
    file.grants.retain(|g| {
        let same_token = g.token_id == token_id;
        if same_token && g.grant_id != grant_id {
            events.push(Event {
                kind: "persistent_replaced",
                grant_id: Some(g.grant_id.clone()),
                token_id: Some(g.token_id.clone()),
                detail: None,
            });
        }
        !same_token
    });
    if file.grants.len() >= MAX_TAINTED_TOKENS {
        return Err((
            StatusCode::INSUFFICIENT_STORAGE,
            "persistent_grant_store_full",
        ));
    }
    file.grants.push(PersistentGrant {
        grant_id: grant_id.clone(),
        session_id: SWITCH_SESSION_ID.to_owned(),
        token_id: token_id.to_owned(),
        token_hash: sha256_bytes(bearer.as_bytes()),
        scope: scope.clone(),
        issued_at_ms: now_ms,
        device_key: Some(public_key.to_owned()),
    });
    switch.grant_id = Some(grant_id.clone());
    switch.collected_at_ms = Some(now_ms);
    file.novie_switch = Some(switch);
    store_persistent_grants(app, uid, &file).map_err(unavailable)?;
    events.push(Event {
        kind: if before.is_some() {
            "novie_switch_recollected"
        } else {
            "novie_switch_collected"
        },
        grant_id: Some(grant_id.clone()),
        token_id: Some(token_id.to_owned()),
        detail: fingerprint(public_key),
    });
    Ok((
        events,
        json!({
            "grantId": grant_id,
            "grantToken": bearer,
            "hermesSessionId": SWITCH_SESSION_ID,
            "scope": scope,
            "iatMs": now_ms,
            "expMs": null,
            "persistent": true,
            "deviceBound": true,
        }),
    ))
}
