//! Two-factor sign-in through [`server_account::Account::handle`] on a Node-shaped cowork.db
//! (synthetic accounts only): enrol, confirm, step-up at sign-in, a wrong code, a replayed code,
//! a recovery code that works once, disabling only with a code, the rate limits, and what is on
//! disk. The TOTP arithmetic itself is pinned by RFC 6238's vectors in the module's own tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use server_account::mfa::{base32_decode, totp_code};
use server_account::{Account, Body, Outcome, Reply, Request, Settings};
use server_auth::{AuthConfig, Authenticator, Creds};
use server_store::rusqlite::Connection;
use server_store::{RustAuth, Writer};
use std::sync::Arc;

const SCHEMA: &str = include_str!("../../server-store/tests/fixtures/node-schema.sql");
const ORIGIN: &str = "https://noevia.example.test";
const SETUP_CODE: &str = "synthetic-setup-code-0001";
const PASSWORD: &str = "synthetic password 0001";
const T0: i64 = 1_800_000_000_000;
const STEP: i64 = 30_000;

struct World {
    dir: tempfile::TempDir,
    node: Connection,
    acct: Account,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let node = Connection::open(server_store::db_path(dir.path())).unwrap();
    node.execute_batch(SCHEMA).unwrap();
    node.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(SETUP_CODE)],
    )
    .unwrap();
    std::fs::write(dir.path().join("secrets.key"), [7u8; 32]).unwrap();
    let switch = RustAuth::owned();
    let writer = Arc::new(Writer::open(dir.path(), switch).unwrap());
    let auth = Arc::new(Authenticator::new(AuthConfig {
        public_origin: ORIGIN.into(),
        additional_origins: vec![],
        legacy_token: String::new(),
        legacy_compat: false,
        trust_proxy: true,
        native_client_auth_env: Some(false),
        origin_from_settings: true,
    }));
    let settings = Settings {
        public_origin: ORIGIN.into(),
        webauthn_rp_id: String::new(),
        trust_proxy: true,
        limit_by_network: false,
        data_dir: dir.path().to_path_buf(),
        dav_available: false,
        dav: server_account::DavEnv::default(),
    };
    let acct = Account::new(writer, auth, settings, switch, T0);
    World { dir, node, acct }
}

#[derive(Default, Clone)]
struct Browser {
    session: Option<String>,
    csrf: Option<String>,
    ip: String,
}

impl Browser {
    fn new(ip: &str) -> Self {
        Browser {
            ip: ip.into(),
            ..Self::default()
        }
    }
}

fn call(
    w: &World,
    b: &mut Browser,
    method: &str,
    path: &str,
    body: &str,
    now: i64,
) -> (u16, serde_json::Value, Reply) {
    let mut cookie = Vec::new();
    if let Some(s) = &b.session {
        cookie.push(format!("cowork_session={s}"));
    }
    if let Some(c) = &b.csrf {
        cookie.push(format!("cowork_csrf={c}"));
    }
    let req = Request {
        method: method.into(),
        path: path.into(),
        creds: Creds {
            cookie: (!cookie.is_empty()).then(|| cookie.join("; ")),
            authorization: None,
            origin: Some(ORIGIN.into()),
            csrf: b.csrf.clone(),
            sec_fetch_site: None,
            method: method.into(),
        },
        user_agent: "synthetic-test".into(),
        content_type: "application/json".into(),
        client_ip: b.ip.clone(),
        body: Body {
            bytes: body.as_bytes().to_vec(),
            over: false,
        },
    };
    let Outcome::Reply(r) = w.acct.handle(&req, now) else {
        panic!("{method} {path} passed to Node");
    };
    for c in &r.cookies {
        let (pair, _) = c.split_once(';').unwrap();
        let (name, value) = pair.split_once('=').unwrap();
        let v = (!value.is_empty()).then(|| value.to_string());
        match name {
            "cowork_session" => b.session = v,
            "cowork_csrf" => b.csrf = v,
            _ => {}
        }
    }
    let v = serde_json::from_str(&r.body).unwrap_or(serde_json::Value::Null);
    (r.status, v, r)
}

/// First-run setup; the browser is left signed in. Returns the account id.
fn setup(w: &World, b: &mut Browser) -> String {
    std::fs::write(
        w.dir.path().join("first-run-setup-code"),
        format!("{SETUP_CODE}\n"),
    )
    .unwrap();
    let body = format!(
        r#"{{"setupCode":"{SETUP_CODE}","publicOrigin":"{ORIGIN}","username":"Owner","password":"{PASSWORD}","diaryEnabled":false}}"#
    );
    let (s, v, r) = call(w, b, "POST", "/api/setup/complete", &body, T0);
    assert_eq!(s, 201, "{}", r.body);
    v["user"]["id"].as_str().unwrap().to_string()
}

fn code_at(secret: &[u8], at: i64) -> String {
    totp_code(secret, u64::try_from(at.div_euclid(STEP)).unwrap())
}

/// Enrol and confirm with the code for `at`; returns (secret, recovery codes).
fn turn_on(w: &World, b: &mut Browser, at: i64) -> (Vec<u8>, Vec<String>) {
    let (s, v, r) = call(w, b, "POST", "/api/auth/mfa/enroll", "{}", at);
    assert_eq!(s, 200, "{}", r.body);
    let secret = base32_decode(v["secret"].as_str().unwrap()).unwrap();
    assert_eq!(secret.len(), 20);
    let uri = v["otpauthUri"].as_str().unwrap();
    assert!(uri.starts_with("otpauth://totp/Noevia:Owner?secret="), "{uri}");
    let body = format!(r#"{{"code":"{}"}}"#, code_at(&secret, at));
    let (s, v, r) = call(w, b, "POST", "/api/auth/mfa/confirm", &body, at);
    assert_eq!(s, 200, "{}", r.body);
    let codes: Vec<String> = v["recoveryCodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    assert_eq!(codes.len(), 10);
    assert!(codes.iter().all(|c| c.len() == 11 && c.as_bytes()[5] == b'-'));
    (secret, codes)
}

/// A password sign-in from a fresh browser; with two-factor on, the token it must finish with.
fn password_step(w: &World, ip: &str, at: i64) -> (Browser, u16, serde_json::Value) {
    let mut b = Browser::new(ip);
    let body = format!(r#"{{"username":"owner","password":"{PASSWORD}"}}"#);
    let (s, v, r) = call(w, &mut b, "POST", "/api/auth/login/password", &body, at);
    assert!(r.cookies.is_empty() || s == 200);
    (b, s, v)
}

fn mfa_step(w: &World, b: &mut Browser, token: &str, code: &str, at: i64) -> (u16, serde_json::Value) {
    let body = format!(r#"{{"mfaToken":"{token}","code":"{code}"}}"#);
    let (s, v, _) = call(w, b, "POST", "/api/auth/login/mfa", &body, at);
    (s, v)
}

fn sessions(w: &World) -> i64 {
    w.node
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
        .unwrap()
}

fn mfa_file(w: &World, id: &str) -> String {
    std::fs::read_to_string(w.dir.path().join("users").join(id).join("account-mfa.json")).unwrap()
}

#[test]
fn password_alone_opens_nothing_once_two_factor_is_on_and_a_code_finishes_the_sign_in() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let (s, v, _) = call(&w, &mut owner, "GET", "/api/auth/mfa", "", T0);
    assert_eq!((s, v["enabled"].as_bool(), v["recoveryRemaining"].as_i64()), (200, Some(false), Some(0)));
    let (secret, _) = turn_on(&w, &mut owner, T0);
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/auth/mfa", "", T0);
    assert_eq!((v["enabled"].as_bool(), v["recoveryRemaining"].as_i64()), (Some(true), Some(10)));
    let before = sessions(&w);

    let at = T0 + STEP;
    let (mut b, status, v) = password_step(&w, "198.51.100.8", at);
    assert_eq!(status, 200);
    assert_eq!(v["mfaRequired"], true);
    assert!(v.get("user").is_none(), "no account details before the second factor");
    assert!(b.session.is_none() && b.csrf.is_none(), "no session cookie yet");
    assert_eq!(sessions(&w), before, "no session row either");
    let token = v["mfaToken"].as_str().unwrap().to_string();
    // The token alone is not a session: an authenticated route still refuses.
    let (s, _, _) = call(&w, &mut b, "GET", "/api/profile", "", at);
    assert_eq!(s, 401);

    let (s, v) = mfa_step(&w, &mut b, &token, &code_at(&secret, at), at);
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["user"]["username"], "Owner");
    assert!(b.session.is_some() && b.csrf.is_some());
    assert_eq!(sessions(&w), before + 1);
    let (s, _, _) = call(&w, &mut b, "GET", "/api/profile", "", at);
    assert_eq!(s, 200);
    // The challenge was spent: the same token cannot sign in a second browser.
    let mut other = Browser::new("198.51.100.9");
    let (s, _) = mfa_step(&w, &mut other, &token, &code_at(&secret, at + STEP), at + STEP);
    assert_eq!(s, 401);
    assert!(other.session.is_none());
}

#[test]
fn a_wrong_code_is_refused_and_a_replayed_code_is_refused() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let (secret, _) = turn_on(&w, &mut owner, T0);
    let at = T0 + STEP;
    let (mut b, _, v) = password_step(&w, "198.51.100.8", at);
    let token = v["mfaToken"].as_str().unwrap().to_string();
    let good = code_at(&secret, at);
    let wrong = if good == "000000" { "000001" } else { "000000" };
    let (s, v) = mfa_step(&w, &mut b, &token, wrong, at);
    assert_eq!((s, v["error"].as_str()), (400, Some("That code is not right.")));
    assert!(b.session.is_none());
    for junk in ["", "abcdef"] {
        let (s, _) = mfa_step(&w, &mut b, &token, junk, at);
        assert_eq!(s, 400, "{junk:?}");
    }
    // The right code still works after the misses (the challenge is kept for retries) ...
    let (s, _) = mfa_step(&w, &mut b, &token, &good, at);
    assert_eq!(s, 200);
    // ... and the same code cannot be used again, even on a fresh challenge inside its window.
    let (mut b2, _, v) = password_step(&w, "198.51.100.10", at + 1000);
    let token2 = v["mfaToken"].as_str().unwrap().to_string();
    let (s, _) = mfa_step(&w, &mut b2, &token2, &good, at + 1000);
    assert_eq!(s, 400, "a code works once");
    assert!(b2.session.is_none());
    // The code of the step before is inside the ±1 window but older than the accepted one.
    let (s, _) = mfa_step(&w, &mut b2, &token2, &code_at(&secret, at - STEP), at + 1000);
    assert_eq!(s, 400, "an older step cannot follow a newer one");
    // The next step's code is fine.
    let (s, _) = mfa_step(&w, &mut b2, &token2, &code_at(&secret, at + STEP), at + 1000);
    assert_eq!(s, 200);
}

#[test]
fn the_window_is_one_step_either_side() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let (secret, _) = turn_on(&w, &mut owner, T0);
    let at = T0 + 10 * STEP;
    let (mut b, _, v) = password_step(&w, "198.51.100.8", at);
    let token = v["mfaToken"].as_str().unwrap().to_string();
    let (s, _) = mfa_step(&w, &mut b, &token, &code_at(&secret, at + 3 * STEP), at);
    assert_eq!(s, 400, "three steps ahead is outside the window");
    let (s, _) = mfa_step(&w, &mut b, &token, &code_at(&secret, at - 3 * STEP), at);
    assert_eq!(s, 400, "three steps behind is outside the window");
    let (s, _) = mfa_step(&w, &mut b, &token, &code_at(&secret, at + STEP), at);
    assert_eq!(s, 200, "one step ahead (a fast phone clock) is accepted");
}

#[test]
fn a_recovery_code_signs_in_once() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let (_, codes) = turn_on(&w, &mut owner, T0);
    let at = T0 + STEP;
    let (mut b, _, v) = password_step(&w, "198.51.100.8", at);
    let token = v["mfaToken"].as_str().unwrap().to_string();
    // Typed in capitals and without the dash, as people do.
    let typed = codes[3].replace('-', "").to_uppercase();
    let (s, _) = mfa_step(&w, &mut b, &token, &typed, at);
    assert_eq!(s, 200);
    let detail: String = w
        .node
        .query_row(
            "SELECT detail FROM audit_events WHERE action='auth.mfa.recovery'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        detail,
        r#"{"address":"198.51.100.8","userAgent":"synthetic-test"}"#
    );
    let (_, v, _) = call(&w, &mut b, "GET", "/api/auth/mfa", "", at);
    assert_eq!(v["recoveryRemaining"], 9);
    // The same code on a new sign-in is spent.
    let (mut b2, _, v) = password_step(&w, "198.51.100.9", at);
    let token2 = v["mfaToken"].as_str().unwrap().to_string();
    let (s, _) = mfa_step(&w, &mut b2, &token2, &codes[3], at);
    assert_eq!(s, 400);
    assert!(b2.session.is_none());
    // Another unused one still works.
    let (s, _) = mfa_step(&w, &mut b2, &token2, &codes[4], at);
    assert_eq!(s, 200);
}

#[test]
fn turning_it_off_needs_a_current_code() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    let (secret, codes) = turn_on(&w, &mut owner, T0);
    let at = T0 + STEP;
    // No code at all, a wrong one: refused, still on.
    let (s, _, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/disable", "{}", at);
    assert_eq!(s, 400);
    let (s, v, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/disable", r#"{"code":"000000"}"#, at);
    assert_eq!((s, v["error"].as_str()), (400, Some("That code is not right.")));
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/auth/mfa", "", at);
    assert_eq!(v["enabled"], true);
    // The code that confirmed it is spent; the next step's code turns it off.
    let (s, _, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/mfa/disable",
        &format!(r#"{{"code":"{}"}}"#, code_at(&secret, T0)),
        T0,
    );
    assert_eq!(s, 400, "the confirming code was already used");
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/mfa/disable",
        &format!(r#"{{"code":"{}"}}"#, code_at(&secret, at)),
        at,
    );
    assert_eq!((s, v["enabled"].as_bool()), (200, Some(false)));
    assert!(!w.dir.path().join("users").join(&id).join("account-mfa.json").exists());
    // Password sign-in is direct again.
    let (b, status, v) = password_step(&w, "198.51.100.8", at);
    assert_eq!(status, 200);
    assert_eq!(v["user"]["username"], "Owner");
    assert!(b.session.is_some());
    // A recovery code can turn it off too: on again, then off with one.
    let (_, codes2) = turn_on(&w, &mut owner, at + 5 * STEP);
    let body = format!(r#"{{"code":"{}"}}"#, codes2[0]);
    let (s, _, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/disable", &body, at + 5 * STEP);
    assert_eq!(s, 200);
    drop(codes);
}

#[test]
fn attempts_are_rate_limited_at_sign_in_and_when_confirming_or_disabling() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    // Confirming: five wrong codes, then even the right one is held back.
    let (s, v, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/enroll", "{}", T0);
    assert_eq!(s, 200);
    let secret = base32_decode(v["secret"].as_str().unwrap()).unwrap();
    let good = code_at(&secret, T0);
    let wrong = if good == "000000" { "000001" } else { "000000" };
    for _ in 0..5 {
        let (s, _, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/confirm", &format!(r#"{{"code":"{wrong}"}}"#), T0);
        assert_eq!(s, 400);
    }
    let (s, _, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/confirm", &format!(r#"{{"code":"{good}"}}"#), T0);
    assert_eq!(s, 429);
    // The window passes: it works.
    let later = T0 + 16 * 60 * 1000;
    let (s, v, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/enroll", "{}", later);
    assert_eq!(s, 200);
    let secret = base32_decode(v["secret"].as_str().unwrap()).unwrap();
    let body = format!(r#"{{"code":"{}"}}"#, code_at(&secret, later));
    let (s, _, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/confirm", &body, later);
    assert_eq!(s, 200, "the limit lifts after the window");
}

#[test]
fn sign_in_attempts_are_limited_per_account() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let (secret, _) = turn_on(&w, &mut owner, T0);
    let at = T0 + STEP;
    let (mut b, _, v) = password_step(&w, "198.51.100.8", at);
    let token = v["mfaToken"].as_str().unwrap().to_string();
    for _ in 0..5 {
        let (s, _) = mfa_step(&w, &mut b, &token, "000000", at);
        assert_eq!(s, 400);
    }
    let (s, _) = mfa_step(&w, &mut b, &token, &code_at(&secret, at), at);
    assert_eq!(s, 429, "the right code is held back after five misses");
    assert!(b.session.is_none());
    // After the window, a fresh challenge and the right code get in.
    let later = at + 16 * 60 * 1000;
    let (mut b2, _, v) = password_step(&w, "198.51.100.8", later);
    let token2 = v["mfaToken"].as_str().unwrap().to_string();
    let (s, _) = mfa_step(&w, &mut b2, &token2, &code_at(&secret, later), later);
    assert_eq!(s, 200);
}

#[test]
fn a_challenge_expires_after_five_minutes() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let (secret, _) = turn_on(&w, &mut owner, T0);
    let at = T0 + STEP;
    let (mut b, _, v) = password_step(&w, "198.51.100.8", at);
    let token = v["mfaToken"].as_str().unwrap().to_string();
    let late = at + 5 * 60 * 1000 + 1;
    let (s, _) = mfa_step(&w, &mut b, &token, &code_at(&secret, late), late);
    assert_eq!(s, 401);
    assert!(b.session.is_none());
}

#[test]
fn what_is_on_disk_is_sealed_and_hashed() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    let (_, v, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/enroll", "{}", T0);
    let b32 = v["secret"].as_str().unwrap().to_string();
    let file = mfa_file(&w, &id);
    assert!(file.contains("enc:v2:"), "{file}");
    assert!(!file.contains(&b32), "the secret is not stored in the clear");
    let secret = base32_decode(&b32).unwrap();
    let body = format!(r#"{{"code":"{}"}}"#, code_at(&secret, T0));
    let (_, v, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/confirm", &body, T0);
    let file = mfa_file(&w, &id);
    assert!(!file.contains(&b32));
    for c in v["recoveryCodes"].as_array().unwrap() {
        let c = c.as_str().unwrap();
        assert!(!file.contains(c) && !file.contains(&c.replace('-', "")), "recovery codes are stored only as digests");
    }
    assert!(!file.contains("pending"), "the pending enrolment is gone once confirmed");
    // A second enrol on an account that has it on is refused.
    let (s, _, _) = call(&w, &mut owner, "POST", "/api/auth/mfa/enroll", "{}", T0 + STEP);
    assert_eq!(s, 409);
}

#[test]
fn an_unreadable_record_never_means_off() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    turn_on(&w, &mut owner, T0);
    std::fs::write(
        w.dir.path().join("users").join(&id).join("account-mfa.json"),
        "{not json",
    )
    .unwrap();
    let (mut b, status, v) = password_step(&w, "198.51.100.8", T0 + STEP);
    assert_ne!(status, 200, "{v}");
    assert!(b.session.is_none());
    let _ = &mut b;
}

#[test]
fn the_step_up_needs_a_browser_session_and_the_right_method() {
    let w = world();
    let mut owner = Browser::new("198.51.100.7");
    setup(&w, &mut owner);
    let mut anon = Browser::new("198.51.100.9");
    let (s, _, _) = call(&w, &mut anon, "GET", "/api/auth/mfa", "", T0);
    assert_eq!(s, 401);
    let (s, _, r) = call(&w, &mut owner, "GET", "/api/auth/mfa/enroll", "", T0);
    assert_eq!(s, 405);
    assert!(r.headers.iter().any(|(k, v)| k == "Allow" && v == "POST"));
    // The sign-in step is public but POST only, and a bad token is the generic refusal.
    let (s, _, _) = call(&w, &mut anon, "POST", "/api/auth/login/mfa", r#"{"mfaToken":"nope","code":"123456"}"#, T0);
    assert_eq!(s, 401);
}
