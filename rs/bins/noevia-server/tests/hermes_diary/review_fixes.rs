//! The owner's own work stays usable, the lock store keeps itself usable, and with both switches off
//! nothing differs from before them.
use super::*;
use noevia_server::hermes_diary_bridge::{BridgeState, MAX_SESSION_LINEAGES, MAX_TAINTED_TOKENS};
use std::os::unix::fs::PermissionsExt as _;

pub(super) const EXTERNAL: &str = "https://api.example.com/v1";

pub(super) fn ctx(b: &Booted, scope: CredentialScope, lineage: LineageHeader) -> EgressContext {
    EgressContext::for_source_with_scope(
        Arc::clone(&b.app.egress_source),
        Some(OWNER_A.into()),
        scope,
        lineage,
    )
}

fn browser(b: &Booted) -> EgressContext {
    ctx(b, CredentialScope::BrowserSession, LineageHeader::Absent)
}

fn novie(b: &Booted) -> EgressContext {
    let token_id = TOK_A_LOCAL.to_owned();
    ctx(
        b,
        CredentialScope::ServiceToken { token_id },
        LineageHeader::Absent,
    )
}

pub(super) async fn external_allowed() -> bool {
    egress::check_outbound_url_async(EXTERNAL, &[])
        .await
        .is_ok()
}

fn taint_file(dir: &Path) -> std::path::PathBuf {
    dir.join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json")
}

/// Token mode, a lasting grant and one Diary read: the state the owner will live in.
async fn after_a_read(dir: &Path) -> Booted {
    seed(dir);
    let b = boot_with_grants(dir, Some("token"), None, true).await;
    let grant = unlock_persistent(&b).await;
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    b
}

/// Every helper that starts work for an account, run inside `ctx`: is external egress allowed there?
async fn through_every_helper(b: &Booted, ctx: EgressContext) -> Vec<(&'static str, bool)> {
    let app = Arc::clone(&b.app);
    egress::scope_context(ctx, async move {
        let src = Arc::clone(&app.egress_source);
        let owner = || Some(OWNER_A.to_owned());
        let mut out = vec![
            (
                "spawn_for_tenant",
                egress::spawn_for_tenant(&app, OWNER_A, external_allowed())
                    .await
                    .unwrap(),
            ),
            (
                "spawn_for_source",
                egress::spawn_for_source(Arc::clone(&src), owner(), external_allowed())
                    .await
                    .unwrap(),
            ),
            (
                "scope_tenant",
                egress::scope_tenant(&app, OWNER_A, external_allowed()).await,
            ),
            (
                "scope_source",
                egress::scope_source(Arc::clone(&src), owner(), external_allowed()).await,
            ),
            (
                "spawn_tenant_job",
                egress::spawn_tenant_job(
                    &app,
                    OWNER_A,
                    egress::BackgroundJob::SignInRefresh,
                    external_allowed(),
                )
                .await
                .unwrap(),
            ),
        ];
        // The blocking pool: storage steps and runs started from there.
        let (app_b, rt) = (Arc::clone(&app), tokio::runtime::Handle::current());
        let (storage, spawned) = egress::spawn_blocking_in_context(move || {
            let src = &app_b.egress_source;
            let (cred, lineage) = egress::caller_scope(src, Some(OWNER_A));
            let storage = egress::url_allowed_for_source_ctx(
                src,
                Some(OWNER_A),
                &cred,
                &lineage,
                "https://dav.example.com/",
            );
            let _in_runtime = rt.enter();
            let task =
                egress::spawn_for_source(Arc::clone(src), Some(OWNER_A.into()), external_allowed());
            (storage, task)
        })
        .await
        .unwrap();
        out.push(("external storage", storage));
        out.push(("run started on the blocking pool", spawned.await.unwrap()));
        out
    })
    .await
}

/// Refused by the front door's Diary lock, not by something behind it.
fn locked(r: &Reply) -> bool {
    r.body.contains("diary_tainted_external_refused")
}

/// The live fault of 2026-12-23: after the first read the container turned "unhealthy", because its health check asks
/// without a sign-in and an unknown caller is refused while any token is locked.
#[tokio::test]
async fn what_works_without_a_sign_in_still_does_after_a_read_and_nothing_else_opened() {
    let d = tempfile::tempdir().unwrap();
    let b = after_a_read(d.path()).await;
    for path in ["/api/setup/status", "/about", "/privacy"] {
        let r = send(b.public_addr, "GET", path, &[], "").await;
        assert_eq!(r.status, 200, "{path}: {}", r.body);
    }
    for path in [
        "/device",
        "/.well-known/webauthn",
        "/viewport.js",
        "/icon-192.png",
    ] {
        let r = send(b.public_addr, "GET", path, &[], "").await;
        assert!(!locked(&r), "{path}: {}", r.body);
    }
    for (method, path) in [
        ("POST", "/api/chat"),
        ("GET", "/api/providers"),
        ("GET", "/api/setup"),
        ("GET", "/api/setup/statuses"),
        ("GET", "/.well-known/other"),
        ("GET", "/app/n8n/"),
        ("GET", "/about/../api/providers"),
    ] {
        let r = send(b.public_addr, method, path, &[], "").await;
        assert!(
            r.status == 403 && locked(&r),
            "{path}: {} {}",
            r.status,
            r.body
        );
    }
}

/// A workflow's webhook has no sign-in, only its own secret. `flows/tests.rs` checks what the run may do; this one that
/// the call gets there at all, through the app's front door.
#[tokio::test]
async fn a_webhook_still_starts_its_workflow_after_a_read_and_only_with_its_secret() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let env = [("NOEVIA_FEATURE_NATIVE_WORKFLOWS", "1".to_owned())];
    let b = boot_inner(d.path(), Some("token"), None, true, None, &env).await;
    let grant = unlock_persistent(&b).await;
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);

    let store = &b.app.flows.as_ref().unwrap().store;
    let steps = r#"{"name":"T","steps":[{"id":"say","name":"Say","kind":"transform","op":"text","input":"hi"}]}"#;
    let id = store
        .create(OWNER_A, &serde_json::from_str(steps).unwrap(), None, 1)
        .unwrap();
    let digest = server_auth::js::digest("nwh_synthetic");
    assert!(store.set_hook(OWNER_A, &id, Some(&digest), 1).unwrap());
    let path = format!("/api/flows/hooks/{id}");
    let with = |secret: &str| vec![format!("Authorization: Bearer {secret}")];

    let r = send(b.public_addr, "POST", &path, &with("nwh_synthetic"), "").await;
    assert_eq!(r.status, 202, "{}", r.body);
    let r = send(b.public_addr, "POST", &path, &with("nwh_wrong"), "").await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(store.runs(OWNER_A, Some(&id), 5).unwrap().len(), 1);
    // Nothing beside it opened, and the front door itself says so: another method, no workflow's id, the list of workflows.
    for (method, path) in [
        ("GET", path.as_str()),
        ("POST", "/api/flows/hooks/../runs"),
        ("POST", "/api/flows/hooks/"),
        ("POST", "/api/flows"),
        ("GET", "/api/flows"),
    ] {
        let r = send(b.public_addr, method, path, &with("nwh_synthetic"), "").await;
        assert!(
            r.status == 403 && locked(&r),
            "{method} {path}: {} {}",
            r.status,
            r.body
        );
    }
}

#[tokio::test]
async fn the_owners_own_work_keeps_its_caller_through_every_helper() {
    let d = tempfile::tempdir().unwrap();
    let b = after_a_read(d.path()).await;
    let device = CredentialScope::DeviceToken {
        grant_id: "phone".into(),
    };
    for scope in [CredentialScope::BrowserSession, device] {
        for (what, ok) in
            through_every_helper(&b, ctx(&b, scope.clone(), LineageHeader::Absent)).await
        {
            assert!(ok, "{what} must work for {scope:?}");
        }
    }
}

#[tokio::test]
async fn a_tainted_token_or_session_stays_blocked_through_every_helper() {
    let d = tempfile::tempdir().unwrap();
    let b = after_a_read(d.path()).await;
    let same_session = LineageHeader::Valid(hash_session_lineage(PERSISTENT_SID));
    let blocked = [
        novie(&b),
        ctx(&b, CredentialScope::BrowserSession, same_session),
        ctx(&b, CredentialScope::Unbound, LineageHeader::Absent),
    ];
    for (i, ctx) in blocked.into_iter().enumerate() {
        for (what, ok) in through_every_helper(&b, ctx).await {
            // Renewing a stored sign-in is a proven job: only a named, tainted caller stops it.
            let proven = i == 2 && what == "spawn_tenant_job";
            assert_eq!(ok, proven, "caller {i}: {what}");
        }
    }
}

#[tokio::test]
async fn a_callers_credential_never_speaks_for_another_account_or_server() {
    let d = tempfile::tempdir().unwrap();
    let b = after_a_read(d.path()).await;
    let other_dir = tempfile::tempdir().unwrap();
    seed(other_dir.path());
    let other = boot(other_dir.path(), Some("token"), None).await;
    let src = Arc::clone(&b.app.egress_source);
    egress::scope_context(browser(&b), async {
        let same = egress::caller_scope(&src, Some(OWNER_A));
        assert_eq!(same.0, CredentialScope::BrowserSession);
        for (source, tenant) in [
            (&src, Some(OWNER_B)),
            (&src, None),
            (&other.app.egress_source, Some(OWNER_A)),
        ] {
            let (cred, _) = egress::caller_scope(source, tenant);
            assert_eq!(cred, CredentialScope::Unbound, "{tenant:?}");
        }
    })
    .await;
    assert_eq!(
        egress::caller_scope(&src, Some(OWNER_A)).0,
        CredentialScope::Unbound
    );
}

/// The real call sites the review named: connected storage and a CLI subscription turn.
#[tokio::test]
async fn storage_and_cli_turns_follow_the_caller_not_the_account() {
    use noevia_server::{cli_provider_routes, project_storage_io, source_storage_io};
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    Connection::open(server_store::db_path(d.path()))
        .unwrap()
        .execute(
            "INSERT INTO storage_connections(user_id,kind,base_url,bucket,region,username,secret,corpus_root,updated_at) VALUES(?1,'webdav','https://dav.example.com/dav','','','u','p','',1)",
            [OWNER_A],
        )
        .unwrap();
    let env = [
        ("NOEVIA_RUST_STORAGE_BROWSE", "1".to_owned()),
        ("NOEVIA_FEATURE_CLI_SIGN_IN", "1".to_owned()),
        ("NOEVIA_FEATURE_CLI_TURNS", "1".to_owned()),
    ];
    let b = boot_inner(d.path(), Some("token"), None, true, None, &env).await;
    let grant = unlock_persistent(&b).await;
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);

    let identity = server_auth::Identity {
        user: server_auth::PublicUser {
            id: OWNER_A.to_owned(),
            username: OWNER_A.to_owned(),
            display_name: "Synthetic".to_owned(),
            role: server_auth::Role::Admin,
            disabled: false,
            diary_enabled: true,
            onboarded: true,
        },
        account_role: server_auth::Role::Admin,
        credential: server_auth::Credential::Legacy,
    };
    for (ctx, refused) in [(browser(&b), false), (novie(&b), true)] {
        let (app, who) = (Arc::clone(&b.app), identity.clone());
        let got = egress::scope_context(ctx, async move {
            egress::spawn_blocking_in_context(move || {
                (
                    matches!(
                        project_storage_io::open(&app, &who),
                        project_storage_io::Opened::Refused(403, _)
                    ),
                    matches!(
                        source_storage_io::open(&app, &who),
                        source_storage_io::Opened::Refused(403, _)
                    ),
                )
            })
            .await
            .unwrap()
        })
        .await;
        assert_eq!(got, (refused, refused));
    }

    let body = json!({"userId": OWNER_A, "prompt": "hi"}).to_string();
    for (cookie, refused) in [
        (Some(COOKIE_A), false),
        (Some(COOKIE_B), true),
        (None, true),
    ] {
        let mut headers = axum::http::HeaderMap::new();
        if let Some(c) = cookie {
            headers.insert(header::COOKIE, c.parse().unwrap());
        }
        let r = cli_provider_routes::internal_turn(&b.app, &headers, body.as_bytes()).await;
        // No CLI runner here: a turn that gets past the lock answers "unavailable".
        assert_eq!(r.status() == StatusCode::FORBIDDEN, refused, "{cookie:?}");
    }
}

// ── the lock store ──

fn cleared_store(tokens: usize, lineages: usize) -> Value {
    let n = now_ms() - 10 * DAY_MS;
    let mut t = serde_json::Map::new();
    for i in 0..tokens {
        let id = format!("{:032x}", 0x1000 + i);
        let at = n + i as i64;
        t.insert(
            id.clone(),
            json!({"tokenId": id, "labelSnapshot": "diary-bridge-consumer", "tainted": false,
                "firstTaintedAtMs": n, "lastReadAtMs": n, "minClearAtMs": n,
                "lastGrantId": "00000000-0000-4000-8000-00000000abcd", "readCount": 3,
                "clearedAtMs": at}),
        );
    }
    let mut l = serde_json::Map::new();
    for i in 0..lineages {
        let h = hash_session_lineage(&format!("old-session-{i}"));
        let at = n + i as i64;
        l.insert(
            h.clone(),
            json!({"lineageHash": h, "sessionIdPrefix": "old-session-",
                "tokenIds": [format!("{:032x}", 0x1000)], "tainted": false, "firstTaintedAtMs": n,
                "lastReadAtMs": n, "minClearAtMs": n, "clearedAtMs": at}),
        );
    }
    json!({"version": 4, "accountTaint": {"tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0,
        "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null, "clearedAtMs": null,
        "migratedFromV3": false}, "tokens": t, "sessionLineages": l})
}

fn stored(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(taint_file(dir)).unwrap()).unwrap()
}

#[tokio::test]
async fn a_full_store_drops_the_oldest_cleared_entries_and_keeps_reading() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let full = cleared_store(MAX_TAINTED_TOKENS, 200);
    write_0600(&taint_file(d.path()), full.to_string().as_bytes());
    let b = boot(d.path(), Some("token"), None).await;
    let (_, _, read) = unlock_and_read_months(&b, "new-1", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    let s = stored(d.path());
    assert_eq!(s["tokens"].as_object().unwrap().len(), MAX_TAINTED_TOKENS);
    assert!(s["tokens"].get(format!("{:032x}", 0x1000)).is_none());
    assert!(s["tokens"].get(format!("{:032x}", 0x1001)).is_some());
    assert_eq!(s["tokens"][TOK_A_LOCAL]["tainted"], true);

    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let full = cleared_store(1, MAX_SESSION_LINEAGES);
    write_0600(&taint_file(d.path()), full.to_string().as_bytes());
    let b = boot(d.path(), Some("token"), None).await;
    let (_, _, read) = unlock_and_read_months(&b, "new-1", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    let s = stored(d.path());
    let kept = s["sessionLineages"].as_object().unwrap();
    assert_eq!(kept.len(), MAX_SESSION_LINEAGES);
    assert!(!kept.contains_key(&hash_session_lineage("old-session-0")));
    assert!(kept.contains_key(&hash_session_lineage("old-session-1")));
}

#[tokio::test]
async fn a_store_full_of_active_locks_drops_none_of_them() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let mut full = cleared_store(1, MAX_SESSION_LINEAGES);
    for l in full["sessionLineages"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        l["tainted"] = json!(true);
        l["clearedAtMs"] = Value::Null;
    }
    write_0600(&taint_file(d.path()), full.to_string().as_bytes());
    let b = boot(d.path(), Some("token"), None).await;
    let (_, _, read) = unlock_and_read_months(&b, "new-1", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 507, "{}", read.body);
    assert_eq!(stored(d.path()), full);
}

#[tokio::test]
async fn the_file_written_is_never_one_the_reader_refuses() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let size = |t| {
        serde_json::to_vec_pretty(&cleared_store(t, 255))
            .unwrap()
            .len()
    };
    let mut tokens = 1;
    while size(tokens + 1) <= MAX_TAINT_FILE_BYTES {
        tokens += 1;
    }
    let near_cap = serde_json::to_vec_pretty(&cleared_store(tokens, 255)).unwrap();
    write_0600(&taint_file(d.path()), &near_cap);
    let b = boot(d.path(), Some("token"), None).await;
    let (_, _, read) = unlock_and_read_months(&b, "new-1", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    assert!(std::fs::metadata(taint_file(d.path())).unwrap().len() <= MAX_TAINT_FILE_BYTES as u64);
    let status = owner_call(&b, "GET", "status", COOKIE_A, Value::Null)
        .await
        .json();
    assert_eq!(status["taintStoreCorrupt"], false);
    assert!(egress::scope_context(browser(&b), external_allowed()).await);
}

#[tokio::test]
async fn an_unreadable_lock_file_stops_its_own_account_only_and_a_repair_counts_at_once() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    write_0600(&taint_file(d.path()), b"{not json");
    let b = boot(d.path(), Some("token"), None).await;
    let of = |uid: &str| {
        EgressContext::for_source_with_scope(
            Arc::clone(&b.app.egress_source),
            Some(uid.to_owned()),
            CredentialScope::BrowserSession,
            LineageHeader::Absent,
        )
    };
    let redirect_ok = |uid: &str| {
        egress::scope_context(of(uid), async {
            egress::check_outbound_url(EXTERNAL, &[]).is_ok()
        })
    };
    assert!(!egress::scope_context(of(OWNER_A), external_allowed()).await);
    assert!(!redirect_ok(OWNER_A).await);
    assert!(egress::scope_context(of(OWNER_B), external_allowed()).await);
    assert!(redirect_ok(OWNER_B).await);
    // Nobody signed in: still every account's trouble.
    assert!(!egress::scope_app(&b.app, external_allowed()).await);
    write_0600(
        &taint_file(d.path()),
        cleared_store(0, 0).to_string().as_bytes(),
    );
    assert!(egress::scope_context(of(OWNER_A), external_allowed()).await);
}

#[tokio::test]
async fn an_old_account_lock_can_be_cleared_while_a_lasting_grant_exists() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let read_at = now_ms() - 30 * 60 * 60 * 1000;
    write_0600(
        &taint_file(d.path()),
        json!({"version": 3, "taint": {"tainted": true, "firstTaintedAtMs": read_at,
            "lastReadAtMs": read_at, "minClearAtMs": read_at + DAY_MS, "lastGrantId": null,
            "lastTokenId": null, "clearedAtMs": null}})
        .to_string()
        .as_bytes(),
    );
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    unlock_persistent(&b).await;
    assert!(!egress::scope_context(browser(&b), external_allowed()).await);
    let clear = || {
        owner_call(
            &b,
            "POST",
            "taint/clear",
            COOKIE_A,
            json!({"confirmed": true}),
        )
    };
    let r = clear().await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(egress::scope_context(browser(&b), external_allowed()).await);
    // The token with the grant took the lock over.
    assert!(!egress::scope_context(novie(&b), external_allowed()).await);
    let again = clear().await;
    assert_eq!(again.json()["error"], "active_grants_present");
}

// ── both switches off ──

fn off_tainted(dir: &Path) -> bool {
    let st = BridgeState::new();
    st.preload_from_disk(dir);
    st.is_tenant_tainted_blocking(Some(dir), OWNER_A)
}

const CLEARED_V3: &str = r#"{"version":3,"taint":{"tainted":false,"firstTaintedAtMs":1,"lastReadAtMs":1,"minClearAtMs":1,"lastGrantId":null,"lastTokenId":null,"clearedAtMs":2}}"#;

#[test]
fn with_the_switches_off_a_link_or_a_loose_mode_locks_nobody() {
    let d = tempfile::tempdir().unwrap();
    let real = d.path().join("elsewhere");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(d.path().join("users")).unwrap();
    std::os::unix::fs::symlink(&real, d.path().join("users").join(OWNER_A)).unwrap();
    assert!(!off_tainted(d.path()));
    let f = real.join("hermes-diary-tainted.json");
    std::fs::write(&f, CLEARED_V3).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::hard_link(&f, real.join("second-name")).unwrap();
    assert!(!off_tainted(d.path()));
    // A lock behind the same link still locks, and per-token mode still refuses the file.
    std::fs::write(
        &f,
        CLEARED_V3.replace("false", "true").replace("2}}", "null}}"),
    )
    .unwrap();
    assert!(off_tainted(d.path()));
    std::fs::write(&f, CLEARED_V3).unwrap();
    let st = BridgeState::new_with_policy(TaintScopeMode::Token, 24);
    assert!(st.is_tenant_tainted_blocking(Some(d.path()), OWNER_A));
    std::fs::remove_file(&f).unwrap();
    assert!(!st.is_tenant_tainted_blocking(Some(d.path()), OWNER_A));
}

#[tokio::test]
async fn with_the_switches_off_reads_write_through_a_linked_directory_and_audit_rows_are_unchanged()
{
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let (link, real) = (
        d.path().join("users").join(OWNER_A),
        d.path().join("elsewhere"),
    );
    std::fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let b = boot(d.path(), None, None).await;
    let (_, _, read) = unlock_and_read_months(&b, "s-1", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    let chat = send(
        b.public_addr,
        "POST",
        "/api/chat",
        &[format!("Authorization: Bearer {SVC_B_CHAT}")],
        r#"{"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(chat.status, 403);
    let rows = std::fs::read_to_string(real.join("hermes-diary-audit.jsonl")).unwrap();
    assert!(rows.contains("\"read\""));
    for new in [
        "tokenId",
        "lineageHashPrefix",
        "taintScopeMode",
        "taint_refused",
        "caller",
    ] {
        assert!(!rows.contains(new), "{new} in {rows}");
    }
}

// ── audit and the five surviving review mutants ──

#[tokio::test]
async fn a_replaced_grant_gets_its_own_end_row() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let first = unlock_persistent(&b).await;
    unlock_persistent(&b).await;
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null)
        .await
        .json();
    let rows: Vec<&Value> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["eventType"] == "persistent_replaced")
        .collect();
    assert_eq!(rows.len(), 1, "{audit}");
    assert_eq!(rows[0]["grantId"], first["grantId"]);
    assert_eq!(rows[0]["tokenId"], TOK_A_LOCAL);
}

#[tokio::test]
async fn a_check_without_any_request_is_nobodys_browser() {
    let d = tempfile::tempdir().unwrap();
    let b = after_a_read(d.path()).await;
    assert!(hermes_diary_bridge::diary_egress_tainted_for_ctx(&b.app, OWNER_A).await);
    let asked = hermes_diary_bridge::diary_egress_tainted_for_ctx(&b.app, OWNER_A);
    assert!(!egress::scope_context(browser(&b), asked).await);
}

#[test]
fn two_session_headers_are_malformed() {
    let mut h = axum::http::HeaderMap::new();
    h.append("x-hermes-session-id", "one".parse().unwrap());
    assert_eq!(
        hermes_diary_bridge::extract_lineage_header(&h),
        LineageHeader::Valid(hash_session_lineage("one"))
    );
    h.append("x-hermes-session-id", "one".parse().unwrap());
    assert_eq!(
        hermes_diary_bridge::extract_lineage_header(&h),
        LineageHeader::Malformed
    );
}

#[test]
fn a_corrupt_file_found_at_startup_stops_the_checks_that_only_look_in_memory() {
    let d = tempfile::tempdir().unwrap();
    write_0600(&taint_file(d.path()), b"{not json");
    for mode in [TaintScopeMode::Account, TaintScopeMode::Token] {
        let st = BridgeState::new_with_policy(mode, 24);
        st.preload_from_disk(d.path());
        assert!(st.is_tenant_tainted_ram_only(OWNER_A), "{mode:?}");
        assert!(st.is_any_tenant_tainted_ram_only(), "{mode:?}");
        assert!(st.is_request_tainted_ram_only(
            OWNER_A,
            &CredentialScope::BrowserSession,
            &LineageHeader::Absent
        ));
    }
}

#[tokio::test]
async fn a_demoted_owner_cannot_read_and_can_again_once_restored() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    let grant = unlock_persistent(&b).await;
    let role = |r: &str| {
        Connection::open(server_store::db_path(d.path()))
            .unwrap()
            .execute("UPDATE users SET role=?1 WHERE id=?2", [r, OWNER_A])
            .unwrap();
    };
    role("member");
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.status, 403, "{}", r.body);
    role("admin");
    let r = persistent_read(&b, &grant, PERSISTENT_SID, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

/// `facts/approved` checks the grant again after it wrote the lock. The facts file is a pipe here, so
/// the call provably waits between its first check and that one while the grant goes away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approved_facts_are_not_returned_when_the_grant_ends_during_the_call() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = Arc::new(boot_with_grants(d.path(), Some("token"), None, true).await);
    let grant = unlock_persistent(&b).await;
    let pipe = d
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-approved-facts.json");
    nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let (call_b, call_grant) = (Arc::clone(&b), grant.clone());
    let call = tokio::spawn(async move {
        let bearer = call_grant["grantToken"].as_str().unwrap().to_owned();
        let headers = bridge_hdrs(&bearer, PERSISTENT_SID, SVC_A_LOCAL);
        let route = "/api/internal/hermes-diary/v1/facts/approved";
        send(call_b.internal_addr, "GET", route, &headers, "").await
    });
    // Opening the write end returns once the server has the read end open.
    let mut writer =
        tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(pipe))
            .await
            .unwrap()
            .unwrap();
    let r = owner_call(
        &b,
        "POST",
        "revoke",
        COOKIE_A,
        json!({"grantId": grant["grantId"]}),
    )
    .await;
    assert_eq!(r.json()["revokedCount"], 1, "{}", r.body);
    std::io::Write::write_all(&mut writer, br#"{"version":1,"facts":[]}"#).unwrap();
    drop(writer);
    let r = call.await.unwrap();
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(r.json()["error"], "grant_revoked");
    assert!(!taint_file(d.path()).exists(), "and it leaves no lock");
}
