//! "Novie can use the Diary": the owner's switch, the Mac's one-time pickup and the key every read
//! must be signed with. The key here is synthetic; on the Mac it lives in the Secure Enclave.
use super::review_fixes::{ctx, external_allowed};
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use noevia_server::hermes_diary_bridge::{pickup_message, proof_message, SWITCH_SESSION_ID};
use p256::ecdsa::{signature::Signer as _, Signature, SigningKey};
use std::sync::atomic::{AtomicU64, Ordering};

const PICKUP: &str = "/api/internal/hermes-diary/v1/switch/pickup";
const APPROVED: &str = "/api/internal/hermes-diary/v1/facts/approved";

pub(super) struct Mac {
    key: SigningKey,
}

impl Mac {
    pub(super) fn new(seed: u8) -> Mac {
        Mac {
            key: SigningKey::from_slice(&[seed; 32]).unwrap(),
        }
    }

    fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.key.verifying_key().to_encoded_point(false).as_bytes())
    }

    fn sign(&self, text: &str) -> String {
        let sig: Signature = self.key.sign(text.as_bytes());
        URL_SAFE_NO_PAD.encode(sig.to_der().as_bytes())
    }

    fn pickup_body(&self, service_token: &str, at: i64) -> Value {
        let (public, nonce) = (self.public(), nonce());
        let signature = self.sign(&pickup_message(service_token, &public, at, &nonce));
        json!({"publicKey": public, "timestampMs": at, "nonce": nonce, "signature": signature})
    }

    async fn pickup(&self, b: &Booted, service_token: &str) -> Reply {
        let body = self.pickup_body(service_token, now_ms());
        post_pickup(b, service_token, &body).await
    }

    fn proof(&self, method: &str, target: &str, body: &str, bearer: &str, at: i64) -> String {
        let nonce = nonce();
        let text = proof_message(method, target, at, &nonce, body.as_bytes(), bearer);
        format!("X-Noevia-Grant-Proof: v1.{at}.{nonce}.{}", self.sign(&text))
    }

    async fn read(&self, b: &Booted, grant: &Value) -> Reply {
        let proof = self.proof("GET", READ_MONTHS, "", bearer(grant), now_ms());
        read_with(b, grant, SVC_A_LOCAL, &[proof]).await
    }
}

fn nonce() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("synthetic-nonce-{:08}", N.fetch_add(1, Ordering::SeqCst))
}

fn bearer(grant: &Value) -> &str {
    grant["grantToken"].as_str().unwrap()
}

async fn post_pickup(b: &Booted, service_token: &str, body: &Value) -> Reply {
    let headers = [
        format!("X-Noevia-Service-Token: {service_token}"),
        "Content-Type: application/json".to_owned(),
    ];
    send(b.internal_addr, "POST", PICKUP, &headers, &body.to_string()).await
}

async fn read_with(b: &Booted, grant: &Value, service_token: &str, extra: &[String]) -> Reply {
    let mut headers = bridge_hdrs(bearer(grant), SWITCH_SESSION_ID, service_token);
    headers.extend_from_slice(extra);
    send(b.internal_addr, "GET", READ_MONTHS, &headers, "").await
}

async fn switch(b: &Booted) -> Value {
    let r = owner_call(b, "GET", "novie-switch", COOKIE_A, Value::Null).await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()
}

pub(super) async fn turn(b: &Booted, on: bool) -> Reply {
    let (route, body) = if on {
        (
            "novie-switch/enable",
            json!({"confirmed": true, "serviceTokenId": TOK_A_LOCAL}),
        )
    } else {
        ("novie-switch/disable", json!({}))
    };
    owner_call(b, "POST", route, COOKIE_A, body).await
}

async fn started(dir: &Path) -> Booted {
    seed(dir);
    boot_with_grants(dir, Some("token"), None, true).await
}

/// Switched on and collected by `mac`.
pub(super) async fn collected(b: &Booted, mac: &Mac) -> Value {
    let r = turn(b, true).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = mac.pickup(b, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()
}

#[tokio::test]
async fn off_by_default_then_on_collected_read_and_off_at_once() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let s = switch(&b).await;
    assert_eq!(
        (&s["available"], &s["enabled"], &s["state"]),
        (&json!(true), &json!(false), &json!("off"))
    );
    assert!(s["serviceToken"].is_null() && s["enabledAtMs"].is_null());
    assert_eq!(
        mac.pickup(&b, SVC_A_LOCAL).await.json()["error"],
        "novie_switch_off"
    );

    let on = turn(&b, true).await;
    assert_eq!(on.json()["state"], "waiting_for_mac", "{}", on.body);
    assert_eq!(on.json()["serviceToken"]["id"], TOK_A_LOCAL);
    let r = mac.pickup(&b, SVC_A_LOCAL).await;
    let grant = r.json();
    assert_eq!(grant["persistent"], true, "{}", r.body);
    assert!(grant["expMs"].is_null());
    let read = mac.read(&b, &grant).await;
    assert_eq!(read.status, 200, "{}", read.body);

    let s = switch(&b).await;
    assert_eq!(s["state"], "on");
    assert!(
        s["collectedAtMs"].is_i64() && s["lastReadAtMs"].is_i64(),
        "{s}"
    );
    assert_eq!(s["deviceKeyFingerprint"].as_str().unwrap().len(), 19);
    for secret in [bearer(&grant), SVC_A_LOCAL, &mac.public(), "ndb1."] {
        assert!(!s.to_string().contains(secret));
    }
    // The owner's own work goes on.
    let owner = ctx(&b, CredentialScope::BrowserSession, LineageHeader::Absent);
    assert!(egress::scope_context(owner, external_allowed()).await);

    let off = turn(&b, false).await;
    assert_eq!((off.status, &off.json()["state"]), (200, &json!("off")));
    let r = mac.read(&b, &grant).await;
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    assert_eq!(
        mac.pickup(&b, SVC_A_LOCAL).await.json()["error"],
        "novie_switch_off"
    );
}

#[tokio::test]
async fn only_the_owners_signed_in_browser_moves_the_switch() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let on = json!({"confirmed": true, "serviceTokenId": TOK_A_LOCAL}).to_string();
    let url = |r: &str| format!("{OWNER_BRIDGE}/novie-switch{r}");
    let json_type = "Content-Type: application/json".to_owned();
    let attempts: Vec<(&str, Vec<String>)> = vec![
        ("nobody", vec![json_type.clone()]),
        (
            "service token",
            vec![
                format!("Authorization: Bearer {SVC_A_LOCAL}"),
                json_type.clone(),
            ],
        ),
        (
            "legacy token",
            vec![
                format!("Authorization: Bearer {LEGACY_TOKEN}"),
                json_type.clone(),
            ],
        ),
        (
            "no CSRF token",
            vec![
                format!("Cookie: {COOKIE_A}"),
                format!("Origin: http://{}", b.public_addr),
                json_type,
            ],
        ),
    ];
    for (who, headers) in attempts {
        for (method, route, body) in [("POST", "/enable", on.as_str()), ("POST", "/disable", "{}")]
        {
            let r = send(b.public_addr, method, &url(route), &headers, body).await;
            assert!(matches!(r.status, 401 | 403), "{who} {route}: {}", r.status);
        }
    }
    // Another owner has their own switch and cannot name this one's token.
    let r = owner_call(
        &b,
        "POST",
        "novie-switch/enable",
        COOKIE_B,
        json!({"confirmed": true, "serviceTokenId": TOK_A_LOCAL}),
    )
    .await;
    assert_eq!(r.json()["error"], "invalid_service_token", "{}", r.body);
    assert_eq!(switch(&b).await["state"], "off");

    let grant = collected(&b, &Mac::new(7)).await;
    let r = owner_call(&b, "POST", "novie-switch/disable", COOKIE_B, json!({})).await;
    assert_eq!(r.status, 200);
    assert_eq!(Mac::new(7).read(&b, &grant).await.status, 200);
    // A member, or an owner whose Diary is off, has no switch.
    let db = Connection::open(server_store::db_path(d.path())).unwrap();
    db.execute("UPDATE user_features SET diary_enabled=0", [])
        .unwrap();
    let r = owner_call(&b, "GET", "novie-switch", COOKIE_A, Value::Null).await;
    assert_eq!(r.json()["error"], "owner_session_required");
    assert_eq!(Mac::new(7).read(&b, &grant).await.status, 403);
}

#[tokio::test]
async fn turning_it_on_asks_for_confirmation_and_one_usable_token() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let enable = |body: Value| owner_call(&b, "POST", "novie-switch/enable", COOKIE_A, body);
    for (body, status, code) in [
        (json!({}), 400, "invalid_switch_request"),
        (
            json!({"confirmed": true, "x": 1}),
            400,
            "invalid_switch_request",
        ),
        (
            json!({"confirmed": false}),
            400,
            "owner_confirmation_required",
        ),
        (
            json!({"confirmed": true, "serviceTokenId": "zz"}),
            400,
            "invalid_service_token_id",
        ),
        (
            json!({"confirmed": true, "serviceTokenId": TOK_B_CHAT}),
            400,
            "diary_token_not_single_scope",
        ),
        (
            json!({"confirmed": true}),
            409,
            "service_token_choice_required",
        ),
    ] {
        let r = enable(body.clone()).await;
        assert_eq!(
            (r.status, r.json()["error"].as_str().unwrap()),
            (status, code),
            "{body}"
        );
    }
    let ids: Vec<Value> = switch(&b).await["candidateTokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].clone())
        .collect();
    assert_eq!(
        ids,
        [
            TOK_REVOKED_OLD,
            TOK_NEW_SAME_LABEL,
            TOK_A2_LOCAL,
            TOK_A_LOCAL
        ]
    );
    for id in [TOK_REVOKED_OLD, TOK_NEW_SAME_LABEL, TOK_A2_LOCAL] {
        revoke_token_in_db(d.path(), id);
    }
    let r = enable(json!({"confirmed": true})).await;
    assert_eq!(r.json()["serviceToken"]["id"], TOK_A_LOCAL, "{}", r.body);
    let again = enable(json!({"confirmed": true})).await;
    assert_eq!(again.json()["enabledAtMs"], r.json()["enabledAtMs"]);

    // The token goes, and the switch with it.
    revoke_token_in_db(d.path(), TOK_A_LOCAL);
    let s = switch(&b).await;
    assert_eq!(
        (&s["state"], &s["unavailableReason"]),
        (&json!("off"), &json!("no_service_token"))
    );
    let r = enable(json!({"confirmed": true})).await;
    assert_eq!(
        (r.status, &r.json()["error"]),
        (409, &json!("no_service_token"))
    );
}

#[tokio::test]
async fn it_is_not_offered_without_the_two_deployment_switches_but_can_always_be_turned_off() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    drop(b);
    for (scope, persistent, why) in [
        (Some("token"), false, "persistent_grant_disabled"),
        (None, true, "per_token_lock_disabled"),
    ] {
        let b = boot_with_grants(d.path(), scope, None, persistent).await;
        let s = switch(&b).await;
        assert_eq!(
            (&s["available"], &s["unavailableReason"], &s["enabled"]),
            (&json!(false), &json!(why), &json!(true))
        );
    }
    let b = boot_with_grants(d.path(), Some("token"), None, false).await;
    assert_eq!(mac.read(&b, &grant).await.status, 403);
    assert_eq!(
        mac.pickup(&b, SVC_A_LOCAL).await.json()["error"],
        "persistent_grant_disabled"
    );
    assert_eq!(turn(&b, false).await.json()["enabled"], false);
    assert_eq!(turn(&b, true).await.status, 403);
    drop(b);
    // Turned off while the deployment switch was off: it does not come back with it.
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    assert_eq!(switch(&b).await["state"], "off");
    assert_eq!(mac.read(&b, &grant).await.json()["error"], "grant_revoked");
}

#[tokio::test]
async fn the_first_key_wins_and_may_collect_again_after_a_lost_reply() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let (mac, thief) = (Mac::new(7), Mac::new(9));
    let first = collected(&b, &mac).await;
    let r = thief.pickup(&b, SVC_A_LOCAL).await;
    assert_eq!(
        (r.status, &r.json()["error"]),
        (409, &json!("grant_already_collected"))
    );
    assert_eq!(mac.read(&b, &first).await.status, 200);

    let second = mac.pickup(&b, SVC_A_LOCAL).await.json();
    assert_eq!(second["grantId"], first["grantId"]);
    assert_eq!(mac.read(&b, &first).await.json()["error"], "grant_revoked");
    assert_eq!(mac.read(&b, &second).await.status, 200);
    // It lasts across a restart.
    drop(b);
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    assert_eq!(mac.read(&b, &second).await.status, 200);
    assert_eq!(switch(&b).await["state"], "on");
}

#[tokio::test]
async fn a_pickup_needs_the_pinned_token_and_a_fresh_signature_by_its_own_key() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    assert_eq!(turn(&b, true).await.status, 200);
    for (token, status, code) in [
        ("nvs_qa-unknown", 401, "service_token_invalid"),
        (SVC_A2_LOCAL, 409, "novie_switch_off"),
        (SVC_MULTI_INF, 403, "diary_token_not_single_scope"),
    ] {
        let r = mac.pickup(&b, token).await;
        assert_eq!(
            (r.status, r.json()["error"].as_str().unwrap()),
            (status, code),
            "{token}"
        );
    }
    let good = mac.pickup_body(SVC_A_LOCAL, now_ms());
    let mut other_key = good.clone();
    other_key["publicKey"] = json!(Mac::new(9).public());
    let for_another_token = mac.pickup_body(SVC_A2_LOCAL, now_ms());
    for body in [other_key, for_another_token] {
        let r = post_pickup(&b, SVC_A_LOCAL, &body).await;
        assert_eq!(r.json()["error"], "pickup_proof_invalid", "{body}");
    }
    let old = mac.pickup_body(SVC_A_LOCAL, now_ms() - 120_000);
    let r = post_pickup(&b, SVC_A_LOCAL, &old).await;
    assert_eq!(r.json()["error"], "pickup_proof_stale");
    let mut extra = good.clone();
    extra["userId"] = json!(OWNER_B);
    let r = post_pickup(&b, SVC_A_LOCAL, &extra).await;
    assert_eq!(r.json()["error"], "invalid_pickup_request");
    assert_eq!(switch(&b).await["state"], "waiting_for_mac");
    assert_eq!(post_pickup(&b, SVC_A_LOCAL, &good).await.status, 200);
    let r = post_pickup(&b, SVC_A_LOCAL, &good).await;
    assert_eq!(r.json()["error"], "pickup_proof_replayed");
    // Never on the public listener.
    let headers = [format!("X-Noevia-Service-Token: {SVC_A_LOCAL}")];
    let r = send(b.public_addr, "POST", PICKUP, &headers, &good.to_string()).await;
    assert!(matches!(r.status, 401 | 403 | 404), "{}", r.status);
}

#[tokio::test]
async fn a_copied_grant_is_useless_without_the_key() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    let bearer = bearer(&grant).to_owned();
    let error = |r: Reply| r.json()["error"].as_str().unwrap_or_default().to_owned();
    let read = |extra: Vec<String>| {
        let (b, grant) = (&b, &grant);
        async move { read_with(b, grant, SVC_A_LOCAL, &extra).await }
    };
    let now = now_ms();
    assert_eq!(error(read(vec![]).await), "grant_proof_required");
    let stolen = Mac::new(9).proof("GET", READ_MONTHS, "", &bearer, now);
    assert_eq!(error(read(vec![stolen]).await), "grant_proof_invalid");
    for (method, target, body, token) in [
        ("POST", READ_MONTHS, "", bearer.as_str()),
        ("GET", APPROVED, "", bearer.as_str()),
        ("GET", READ_MONTHS, "x", bearer.as_str()),
        ("GET", READ_MONTHS, "", "ndb1.other"),
    ] {
        let p = mac.proof(method, target, body, token, now);
        assert_eq!(error(read(vec![p]).await), "grant_proof_invalid");
    }
    for at in [now - 120_000, now + 120_000] {
        let p = mac.proof("GET", READ_MONTHS, "", &bearer, at);
        assert_eq!(error(read(vec![p]).await), "grant_proof_stale");
    }
    let once = mac.proof("GET", READ_MONTHS, "", &bearer, now_ms());
    let twice = vec![once.clone(), once.clone()];
    assert_eq!(error(read(twice).await), "grant_proof_required");
    let r = read(vec![once.clone()]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(error(read(vec![once]).await), "grant_proof_replayed");
}

#[tokio::test]
async fn turning_it_off_during_a_read_returns_no_content() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let gate = Arc::new(DiaryGate::default());
    let held = Some(Arc::clone(&gate));
    let b = Arc::new(boot_inner(d.path(), Some("token"), None, true, held, &[]).await);
    let grant = collected(&b, &Mac::new(7)).await;
    let task_b = Arc::clone(&b);
    let read = tokio::spawn(async move { Mac::new(7).read(&task_b, &grant).await });
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .unwrap();
    assert_eq!(turn(&b, false).await.json()["state"], "off");
    gate.release.notify_one();
    let r = read.await.unwrap();
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    assert!(!r.body.contains("2026-12"));
    // Nor does the late read pause the owner's jobs again.
    assert_eq!(switch(&b).await["jobsPaused"], false);
    assert_eq!(jobs_run(&b).await, [true; 3]);
}

#[tokio::test]
async fn off_also_ends_timed_unlocks_of_that_token_and_revoke_turns_the_switch_off() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    collected(&b, &mac).await;
    let (_, timed, r) = unlock_and_read_months(&b, "timed", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(turn(&b, false).await.status, 200);
    let headers = bridge_hdrs(&timed, "timed", SVC_A_LOCAL);
    let r = send(b.internal_addr, "GET", READ_MONTHS, &headers, "").await;
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);

    let grant = collected(&b, &mac).await;
    revoke_grant(&b, grant["grantId"].as_str().unwrap()).await;
    assert_eq!(switch(&b).await["state"], "off");
}

#[tokio::test]
async fn every_use_is_logged_with_its_caller_and_no_secret() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    let proof = mac.proof("GET", READ_MONTHS, "", bearer(&grant), now_ms());
    let caller = "X-Noevia-Caller: pid=42 exe=/opt/qa/python3 <b>thread</b>=abc".to_owned();
    let r = read_with(&b, &grant, SVC_A_LOCAL, &[proof, caller]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(turn(&b, false).await.status, 200);
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null).await;
    let doc = audit.json();
    let rows = doc["entries"].as_array().unwrap();
    let of = |kind: &str| rows.iter().find(|e| e["eventType"] == kind).cloned();
    for kind in [
        "novie_switch_on",
        "novie_switch_collected",
        "novie_switch_off",
        "persistent_revoke",
    ] {
        assert_eq!(of(kind).unwrap()["tokenId"], TOK_A_LOCAL, "{kind}");
    }
    assert_eq!(
        of("read").unwrap()["caller"],
        "pid=42 exe=/opt/qa/python3 bthread/b=abc"
    );
    for secret in [bearer(&grant), SVC_A_LOCAL, &mac.public()] {
        assert!(!audit.body.contains(secret));
    }
}

#[tokio::test]
async fn a_damaged_ledger_gives_no_access_and_no_false_off() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    let whole = std::fs::read_to_string(grants_file(d.path())).unwrap();
    let mut no_key: Value = serde_json::from_str(&whole).unwrap();
    no_key["grants"][0]["deviceKey"] = json!("AAAA");
    let mut half: Value = serde_json::from_str(&whole).unwrap();
    half["novie_switch"]["collectedAtMs"].take();
    for bad in ["{".to_owned(), no_key.to_string(), half.to_string()] {
        write_0600(&grants_file(d.path()), bad.as_bytes());
        assert_eq!(mac.read(&b, &grant).await.status, 503, "{bad}");
        assert_eq!(turn(&b, false).await.status, 503);
        assert_eq!(turn(&b, true).await.status, 503);
        assert_eq!(mac.pickup(&b, SVC_A_LOCAL).await.status, 503);
    }
    write_0600(&grants_file(d.path()), whole.as_bytes());
    assert_eq!(mac.read(&b, &grant).await.status, 200);
}

/// Her bridge asks `/session-policy` before every read, so both sides of that pair must be free.
#[tokio::test]
async fn novie_reads_as_often_as_she_likes_and_other_grants_keep_their_limit() {
    const POLICY: &str = "/api/internal/hermes-diary/v1/session-policy";
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    for i in 0..40 {
        for target in [POLICY, READ_MONTHS] {
            let proof = mac.proof("GET", target, "", bearer(&grant), now_ms());
            let mut headers = bridge_hdrs(bearer(&grant), SWITCH_SESSION_ID, SVC_A_LOCAL);
            headers.push(proof);
            let r = send(b.internal_addr, "GET", target, &headers, "").await;
            assert_eq!(r.status, 200, "{i} {target}: {}", r.body);
        }
    }
    // Her reads count against nobody else, and a timed unlock still stops at six.
    let (_, timed, first) = unlock_and_read_months(&b, "timed", TOK_A2_LOCAL, SVC_A2_LOCAL).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let headers = bridge_hdrs(&timed, "timed", SVC_A2_LOCAL);
    let mut codes = Vec::new();
    for _ in 0..6 {
        let r = send(b.internal_addr, "GET", READ_MONTHS, &headers, "").await;
        codes.push(r.status);
    }
    assert_eq!(codes, [200, 200, 200, 200, 200, 429]);
}

/// The checks the paused jobs really make, all without a caller: scheduled agents and workflows (and
/// those a webhook starts), the external search index and server-wide work.
async fn jobs_run(b: &Booted) -> Vec<bool> {
    let src = Arc::clone(&b.app.egress_source);
    let user = Some(OWNER_A.to_owned());
    vec![
        egress::spawn_for_source(Arc::clone(&src), user, external_allowed())
            .await
            .unwrap(),
        egress::url_allowed_for_source(&src, None, "https://embed.example.com/v1"),
        egress::scope_app(&b.app, external_allowed()).await,
    ]
}

#[tokio::test]
async fn paused_jobs_go_on_when_the_switch_goes_off_and_pause_again_with_the_next_read() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    assert_eq!(switch(&b).await["jobsPaused"], false, "nothing read yet");
    assert_eq!(jobs_run(&b).await, [true; 3]);
    assert_eq!(mac.read(&b, &grant).await.status, 200);
    assert_eq!(switch(&b).await["jobsPaused"], true);
    assert_eq!(jobs_run(&b).await, [false; 3]);

    assert_eq!(turn(&b, false).await.json()["jobsPaused"], false);
    assert_eq!(jobs_run(&b).await, [true; 3]);
    // The lock itself stays: for the token, for its session, and for a caller nobody verified.
    let token = CredentialScope::ServiceToken {
        token_id: TOK_A_LOCAL.into(),
    };
    let session = LineageHeader::Valid(hash_session_lineage(SWITCH_SESSION_ID));
    for (scope, lineage) in [
        (token, LineageHeader::Absent),
        (CredentialScope::BrowserSession, session),
        (CredentialScope::Legacy, LineageHeader::Absent),
    ] {
        let held = ctx(&b, scope.clone(), lineage);
        assert!(
            !egress::scope_context(held, external_allowed()).await,
            "{scope:?}"
        );
    }
    drop(b);
    let b = boot_with_grants(d.path(), Some("token"), None, true).await;
    assert_eq!(jobs_run(&b).await, [true; 3], "after a restart");

    let grant = collected(&b, &mac).await;
    assert_eq!(mac.read(&b, &grant).await.status, 200);
    assert_eq!(
        jobs_run(&b).await,
        [false; 3],
        "the next read pauses them again"
    );
    revoke_grant(&b, grant["grantId"].as_str().unwrap()).await;
    assert_eq!(
        jobs_run(&b).await,
        [true; 3],
        "revoking turns it off as well"
    );
}

/// Two ways to end the switch without its own button.
#[tokio::test]
async fn a_deleted_token_or_a_replaced_grant_does_not_leave_the_jobs_paused() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    assert_eq!(mac.read(&b, &grant).await.status, 200);
    // A new lasting unlock takes the switch's place: the token still has access, so they wait for it.
    let other = unlock_persistent(&b).await;
    let now = switch(&b).await;
    assert_eq!(
        (&now["state"], &now["jobsPaused"]),
        (&json!("off"), &json!(true))
    );
    revoke_grant(&b, other["grantId"].as_str().unwrap()).await;
    assert_eq!(jobs_run(&b).await, [true; 3]);

    let grant = collected(&b, &mac).await;
    assert_eq!(mac.read(&b, &grant).await.status, 200);
    assert_eq!(jobs_run(&b).await, [false; 3]);
    revoke_token_in_db(d.path(), TOK_A_LOCAL);
    let now = switch(&b).await;
    assert_eq!(
        (&now["state"], &now["jobsPaused"]),
        (&json!("off"), &json!(false))
    );
    assert_eq!(jobs_run(&b).await, [true; 3]);
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null).await;
    assert!(audit.body.contains("service_token_gone"));
}

#[tokio::test]
async fn another_tokens_lock_keeps_the_jobs_paused() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    assert_eq!(mac.read(&b, &grant).await.status, 200);
    let (_, _, r) = unlock_and_read_months(&b, "timed", TOK_A2_LOCAL, SVC_A2_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(turn(&b, false).await.json()["jobsPaused"], true);
    assert_eq!(jobs_run(&b).await, [false; 3]);
}

#[tokio::test]
async fn off_ends_a_timed_read_already_running() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let gate = Arc::new(DiaryGate::default());
    let held = Some(Arc::clone(&gate));
    let b = Arc::new(boot_inner(d.path(), Some("token"), None, true, held, &[]).await);
    assert_eq!(turn(&b, true).await.status, 200);
    let task_b = Arc::clone(&b);
    let read = tokio::spawn(async move {
        unlock_and_read_months(&task_b, "timed", TOK_A_LOCAL, SVC_A_LOCAL)
            .await
            .2
    });
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .unwrap();
    assert_eq!(turn(&b, false).await.json()["state"], "off");
    gate.release.notify_one();
    let r = read.await.unwrap();
    assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    assert!(!r.body.contains("2026-12"));
    // Nor does the late read pause the owner's jobs again.
    assert_eq!(switch(&b).await["jobsPaused"], false);
    assert_eq!(jobs_run(&b).await, [true; 3]);
}

#[tokio::test]
async fn off_with_a_damaged_ledger_still_ends_every_timed_unlock() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    assert_eq!(turn(&b, true).await.status, 200);
    let (_, first, r) = unlock_and_read_months(&b, "one", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let (_, second, r) = unlock_and_read_months(&b, "two", TOK_A2_LOCAL, SVC_A2_LOCAL).await;
    assert_eq!(r.status, 200, "{}", r.body);
    write_0600(&grants_file(d.path()), b"{");
    let off = turn(&b, false).await;
    assert_eq!(off.status, 503, "{}", off.body);
    for (bearer, sid, svc) in [(&first, "one", SVC_A_LOCAL), (&second, "two", SVC_A2_LOCAL)] {
        let headers = bridge_hdrs(bearer, sid, svc);
        let r = send(b.internal_addr, "GET", READ_MONTHS, &headers, "").await;
        assert_eq!(r.json()["error"], "grant_revoked", "{}", r.body);
    }
    let audit = owner_call(&b, "GET", "audit", COOKIE_A, Value::Null).await;
    assert_eq!(audit.body.matches("\"eventType\":\"revoke\"").count(), 2);
}

#[tokio::test]
async fn a_locked_token_cannot_reach_the_backup() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let mac = Mac::new(7);
    let grant = collected(&b, &mac).await;
    assert_eq!(mac.read(&b, &grant).await.status, 200);
    let headers = [format!("Authorization: Bearer {SVC_A_LOCAL}")];
    for step in ["run", "copy", "verify"] {
        let route = format!("/api/admin/offsite-backup/{step}");
        let r = send(b.public_addr, "POST", &route, &headers, "").await;
        assert_eq!(r.status, 403, "{step}: {}", r.body);
    }
}

/// A signature a real Secure Enclave made through the client's own code, with a throwaway key: both
/// sides build the same text, and the Enclave's DER is what the server reads.
#[test]
fn a_real_secure_enclave_signature_verifies() {
    use p256::ecdsa::{signature::Verifier as _, VerifyingKey};
    let key = URL_SAFE_NO_PAD
        .decode("BACxob0AWWjpfGEBy1PlVrBOc-4rnHgiXxWwNDYYB_kAk_eA9oGcdv7LnLKMWQ78TThI-YnHW5YWzPsLOCwjcUk")
        .unwrap();
    let sig = URL_SAFE_NO_PAD
        .decode("MEQCIAJLr5KAIbXNs_gRjGg-l9v9C6M62-MZ24eZizqs60_nAiB3U83N7223-soTNVlelXJK3lSzqgrRVo7VEaGpgSjzyg")
        .unwrap();
    let key = VerifyingKey::from_sec1_bytes(&key).unwrap();
    let sig = Signature::from_der(&sig).unwrap();
    let text = |day: &str| {
        let target = format!("/api/internal/hermes-diary/v1/day?date={day}");
        proof_message(
            "GET",
            &target,
            1_766_361_600_000,
            "synthetic-nonce-01",
            b"",
            "ndb1.synthetic",
        )
    };
    assert!(key.verify(text("2026-12-20").as_bytes(), &sig).is_ok());
    assert!(key.verify(text("2026-12-21").as_bytes(), &sig).is_err());
}
