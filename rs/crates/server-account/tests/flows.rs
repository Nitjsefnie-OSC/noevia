//! End-to-end flows through [`server_account::Account::handle`] on a Node-shaped cowork.db
//! (synthetic accounts only): first-run setup, the session it opens, password sign-in and its
//! limits, invitations, disabling, recovery revoking every credential, app passwords, a passkey
//! registered and used, device sign-in with refresh rotation and reuse detection, and the
//! account records. Node's behaviour is checked by the corpus replay (CI); these pin the Rust
//! side's own invariants.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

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

struct World {
    dir: tempfile::TempDir,
    node: Connection,
    acct: Account,
}

fn world(native: bool) -> World {
    world_with(native, server_account::DavEnv::default())
}

fn world_with(native: bool, dav: server_account::DavEnv) -> World {
    world_with_origin(native, dav, ORIGIN)
}

fn world_with_origin(native: bool, dav: server_account::DavEnv, origin: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let node = Connection::open(server_store::db_path(dir.path())).unwrap();
    node.execute_batch(SCHEMA).unwrap();
    node.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(SETUP_CODE)],
    )
    .unwrap();
    std::fs::write(
        dir.path().join("first-run-setup-code"),
        format!("{SETUP_CODE}\n"),
    )
    .unwrap();
    let switch = RustAuth::owned();
    let writer = Arc::new(Writer::open(dir.path(), switch).unwrap());
    let auth = Arc::new(Authenticator::new(AuthConfig {
        public_origin: origin.into(),
        additional_origins: vec![],
        legacy_token: String::new(),
        legacy_compat: false,
        trust_proxy: true,
        native_client_auth_env: Some(native),
        origin_from_settings: true,
        old_cookie_names: true,
    }));
    let settings = Settings {
        public_origin: origin.into(),
        webauthn_rp_id: String::new(),
        trust_proxy: true,
        data_dir: dir.path().to_path_buf(),
        dav_available: false,
        dav,
    };
    // Real producer registration is now a prerequisite for device issuance.
    // Keep the original flow expectations; do not bypass the final context gate.
    use server_account::feature_context::{
        source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ContextSource, Control,
        Controller, FeatureRuntime, Registration, Snapshot,
    };
    let mut env = [None; 26];
    let native_index = server_features::Feature::ALL
        .iter()
        .position(|f| *f == server_features::Feature::NativeClientAuth)
        .unwrap();
    env[native_index] = Some(native);
    let controller = Arc::new(Controller::new(
        Arc::new(FeatureRuntime::new().unwrap()),
        env,
    ));
    let facts = BootFacts {
        env,
        restart: [false, false],
        browser: BrowserFact::Available,
        code: false,
        trust_proxy: true,
    };
    let snapshot = writer
        .read(|r| {
            Ok(Snapshot {
                decision: source_fingerprint(r, ContextSource::Decision)?,
                machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                choice: None,
                system_one_unconfigured: true,
            })
        })
        .unwrap();
    let cancel = Cancellation::default();
    let control = Control {
        request: uuid::Uuid::new_v4(),
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
        cancelled: cancel.signal(),
    };
    let registered = controller
        .register(
            &writer,
            &control,
            Registration {
                boot: uuid::Uuid::new_v4(),
                session: uuid::Uuid::new_v4(),
                facts: facts.clone(),
                snapshot,
            },
            |tx| startup::initialize(tx, &facts, T0),
        )
        .unwrap();
    assert!(matches!(
        registered,
        server_account::feature_context::Reply::Ready(_)
    ));
    let acct = Account::new(writer, auth, settings, switch, T0).with_feature_context(controller);
    World { dir, node, acct }
}

/// A browser: its cookie jar and CSRF token.
#[derive(Default, Clone)]
struct Browser {
    session: Option<String>,
    csrf: Option<String>,
    ip: String,
    /// Send no Origin header (a native client, or a browser whose Origin was lost).
    no_origin: bool,
    /// The `Sec-Fetch-Site` header, as a browser sends it.
    fetch_site: Option<String>,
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
            origin: (!b.no_origin).then(|| ORIGIN.into()),
            csrf: b.csrf.clone(),
            sec_fetch_site: b.fetch_site.clone(),
            method: method.into(),
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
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

fn count(w: &World, sql: &str) -> i64 {
    w.node.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn setup(w: &World, b: &mut Browser) -> String {
    let body = format!(
        r#"{{"setupCode":"{SETUP_CODE}","publicOrigin":"{ORIGIN}","username":"Owner","password":"{PASSWORD}","diaryEnabled":true}}"#
    );
    let (s, v, r) = call(w, b, "POST", "/api/setup/complete", &body, T0);
    assert_eq!(s, 201, "{}", r.body);
    assert_eq!(v["migrationRequired"], true);
    assert_eq!(v["user"]["role"], "admin");
    assert_eq!(v["user"]["onboarded"], false);
    assert_eq!(v["user"]["diaryEnabled"], true);
    assert_eq!(r.cookies.len(), 4);
    assert!(
        r.cookies[0].starts_with("__Host-noevia_session=")
            && r.cookies[0].ends_with("Max-Age=2592000; Secure"),
        "{}",
        r.cookies[0]
    );
    assert!(
        r.cookies[1].starts_with("__Host-noevia_csrf=")
            && r.cookies[1].ends_with("Max-Age=2592000; Secure"),
        "{}",
        r.cookies[1]
    );
    assert!(
        r.cookies[2].starts_with("cowork_session=")
            && r.cookies[2].ends_with("Max-Age=2592000; Secure"),
        "{}",
        r.cookies[2]
    );
    assert!(
        r.cookies[3].starts_with("cowork_csrf=")
            && r.cookies[3].ends_with("Max-Age=2592000; Secure"),
        "{}",
        r.cookies[3]
    );
    v["user"]["id"].as_str().unwrap().to_string()
}

#[test]
fn plain_http_keeps_old_names_and_https_logout_clears_both() {
    let w = world(false);
    let mut owner = Browser::new("192.0.2.1");
    let _uid = setup(&w, &mut owner);
    let (los, _, lor) = call(&w, &mut owner, "POST", "/api/auth/logout", "", T0);
    assert_eq!(los, 200);
    assert_eq!(lor.cookies.len(), 4, "{:?}", lor.cookies);
    for name in [
        "__Host-noevia_session=;",
        "__Host-noevia_csrf=;",
        "cowork_session=;",
        "cowork_csrf=;",
    ] {
        assert!(
            lor.cookies
                .iter()
                .any(|c| c.starts_with(name) && c.contains("Max-Age=0") && c.ends_with("; Secure")),
            "logout must clear {name}: {:?}",
            lor.cookies
        );
    }

    let w_http = world_with_origin(false, server_account::DavEnv::default(), "http://127.0.0.1:8021");
    let mut http_browser = Browser::new("192.0.2.2");
    let http_body = format!(
        r#"{{"setupCode":"{SETUP_CODE}","publicOrigin":"http://127.0.0.1:8021","username":"HttpOwner","password":"{PASSWORD}","diaryEnabled":false}}"#
    );
    let http_req = Request {
        method: "POST".into(),
        path: "/api/setup/complete".into(),
        creds: Creds {
            method: "POST".into(),
            origin: Some("http://127.0.0.1:8021".into()),
            sec_fetch_site: Some("same-origin".into()),
            cookie: None,
            csrf: None,
            authorization: None,
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
        },
        user_agent: "Browser/1.0".into(),
        content_type: "application/json".into(),
        client_ip: "192.0.2.2".into(),
        body: server_account::Body {
            bytes: http_body.into_bytes(),
            over: false,
        },
    };
    let Outcome::Reply(hr) = w_http.acct.handle(&http_req, T0) else {
        panic!("expected reply");
    };
    assert_eq!(hr.status, 201, "{}", hr.body);
    assert_eq!(hr.cookies.len(), 2, "{:?}", hr.cookies);
    assert!(hr.cookies[0].starts_with("cowork_session=") && !hr.cookies[0].contains("Secure"));
    assert!(hr.cookies[1].starts_with("cowork_csrf=") && !hr.cookies[1].contains("Secure"));
    for c in &hr.cookies {
        let kv = c.split(';').next().unwrap();
        let (k, v) = kv.split_once('=').unwrap();
        match k {
            "cowork_session" => http_browser.session = Some(v.to_string()),
            "cowork_csrf" => http_browser.csrf = Some(v.to_string()),
            _ => panic!("unexpected plain-http cookie {k}"),
        }
    }
    let (hs, _, _) = call(&w_http, &mut http_browser, "GET", "/api/auth/session", "", T0);
    assert_eq!(hs, 200);
}

#[test]
fn multi_address_https_main_with_http_secondary_and_previous_origins() {
    let dir = tempfile::tempdir().unwrap();
    let node = Connection::open(server_store::db_path(dir.path())).unwrap();
    node.execute_batch(SCHEMA).unwrap();
    node.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(SETUP_CODE)],
    )
    .unwrap();
    node.execute(
        "INSERT INTO settings VALUES('public_origin', ?1)",
        [ORIGIN],
    )
    .unwrap();
    let prev_http = "http://192.0.2.11:8021";
    let addl_http = "http://192.0.2.10:8021";
    node.execute(
        "INSERT INTO settings VALUES('previous_origins', ?1)",
        [format!(r#"["{prev_http}"]"#)],
    )
    .unwrap();
    let writer = Arc::new(Writer::open(dir.path(), RustAuth::Enforce).unwrap());
    let auth = Arc::new(Authenticator::new(AuthConfig {
        public_origin: ORIGIN.into(),
        additional_origins: vec![addl_http.into()],
        legacy_token: String::new(),
        legacy_compat: false,
        trust_proxy: false,
        native_client_auth_env: None,
        origin_from_settings: true,
        old_cookie_names: true,
    }));
    let w = World {
        dir,
        node,
        acct: Account::new(writer, auth, Settings::default()),
    };
    let mut owner = Browser::new("192.0.2.1");
    let _uid = setup(&w, &mut owner);

    // Helper: sign in, load, write, sign out against a given trusted origin.
    let call_origin = |origin: &str,
                       session: Option<&str>,
                       csrf: Option<&str>,
                       method: &str,
                       path: &str,
                       body: &str,
                       want_secure: bool| {
        let mut cookie_parts = Vec::new();
        if let Some(s) = session {
            if want_secure {
                cookie_parts.push(format!("__Host-noevia_session={s}"));
            }
            cookie_parts.push(format!("cowork_session={s}"));
        }
        if let Some(c) = csrf {
            if want_secure {
                cookie_parts.push(format!("__Host-noevia_csrf={c}"));
            }
            cookie_parts.push(format!("cowork_csrf={c}"));
        }
        let req = Request {
            method: method.into(),
            path: path.into(),
            creds: Creds {
                method: method.into(),
                origin: Some(origin.into()),
                sec_fetch_site: Some("same-origin".into()),
                cookie: (!cookie_parts.is_empty()).then(|| cookie_parts.join("; ")),
                csrf: csrf.map(str::to_owned),
                authorization: None,
                sec_fetch_mode: None,
                sec_fetch_dest: None,
                x_forwarded_proto: None,
            },
            user_agent: "synthetic-test".into(),
            content_type: "application/json".into(),
            client_ip: "192.0.2.1".into(),
            body: Body {
                bytes: body.as_bytes().to_vec(),
                over: false,
            },
        };
        let Outcome::Reply(reply) = w.acct.handle(&req, T0 + 10) else {
            panic!("expected reply for {origin} {method} {path}");
        };
        reply
    };

    for (addr, want_secure) in [(ORIGIN, true), (addl_http, false), (prev_http, false)] {
        let login = call_origin(
            addr,
            None,
            None,
            "POST",
            "/api/auth/login/password",
            &format!(r#"{{"username":"Owner","password":"{PASSWORD}"}}"#),
            want_secure,
        );
        assert_eq!(login.status, 200, "{addr}: {}", login.body);
        if want_secure {
            assert_eq!(login.cookies.len(), 4, "{addr}: {:?}", login.cookies);
            assert!(login.cookies.iter().all(|c| c.ends_with("; Secure")));
        } else {
            assert_eq!(login.cookies.len(), 2, "{addr}: {:?}", login.cookies);
            assert!(login.cookies.iter().all(|c| !c.starts_with("__Host-") && !c.contains("Secure")));
        }
        let mut sess = None;
        let mut csrf = None;
        for c in &login.cookies {
            let (k, v) = c.split(';').next().unwrap().split_once('=').unwrap();
            if k == "cowork_session" {
                sess = Some(v.to_string());
            } else if k == "cowork_csrf" {
                csrf = Some(v.to_string());
            }
        }
        let load = call_origin(addr, sess.as_deref(), csrf.as_deref(), "GET", "/api/auth/session", "", want_secure);
        assert_eq!(load.status, 200, "{addr} load");
        let write = call_origin(
            addr,
            sess.as_deref(),
            csrf.as_deref(),
            "PATCH",
            "/api/profile",
            r#"{"displayName":"QA Updated"}"#,
            want_secure,
        );
        assert_eq!(write.status, 200, "{addr} write: {}", write.body);
        let logout = call_origin(addr, sess.as_deref(), csrf.as_deref(), "POST", "/api/auth/logout", "", want_secure);
        assert_eq!(logout.status, 200, "{addr} logout");
        if want_secure {
            assert_eq!(logout.cookies.len(), 4, "{addr} logout: {:?}", logout.cookies);
            assert!(logout.cookies.iter().all(|c| c.ends_with("; Secure")));
        } else {
            assert_eq!(logout.cookies.len(), 2, "{addr} logout: {:?}", logout.cookies);
            assert!(logout.cookies.iter().all(|c| !c.starts_with("__Host-") && !c.contains("Secure")));
        }
    }
}

#[test]
fn first_run_setup_signs_the_owner_in_once() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    let (s, v, _) = call(&w, &mut owner, "GET", "/api/setup/status", "", T0);
    assert_eq!(
        (s, v["configured"].clone(), v["publicOrigin"].clone()),
        (200, false.into(), ORIGIN.into())
    );
    // A wrong code, then the right one; the code is single use and its file goes.
    let (s, _, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/setup/complete",
        r#"{"setupCode":"nope"}"#,
        T0,
    );
    assert_eq!(s, 401);
    let id = setup(&w, &mut owner);
    assert!(!w.dir.path().join("first-run-setup-code").exists());
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM settings WHERE key='setup_code_hash'"
        ),
        0
    );
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action='setup.complete'"
        ),
        1
    );
    let (s, _, _) = call(
        &w,
        &mut owner.clone(),
        "POST",
        "/api/setup/complete",
        "{}",
        T0,
    );
    assert_eq!(s, 409);
    let (s, v, _) = call(&w, &mut owner, "GET", "/api/auth/session", "", T0 + 1);
    assert_eq!(s, 200);
    assert_eq!(v["user"]["id"], id.as_str());
    assert_eq!(v["csrfToken"], owner.csrf.clone().unwrap().as_str());
    // Writes need the CSRF token.
    let mut no_csrf = Browser {
        csrf: None,
        ..owner.clone()
    };
    let (s, v, _) = call(
        &w,
        &mut no_csrf,
        "PATCH",
        "/api/profile",
        r#"{"displayName":"x"}"#,
        T0 + 2,
    );
    assert_eq!((s, v["error"].clone()), (403, "invalid CSRF token".into()));
    let (s, _, _) = call(
        &w,
        &mut owner,
        "PATCH",
        "/api/profile",
        r#"{"displayName":"  Renamed  "}"#,
        T0 + 2,
    );
    assert_eq!(s, 200);
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/profile", "", T0 + 3);
    assert_eq!(v["user"]["displayName"], "Renamed");
    assert_eq!(v["sessions"][0]["current"], true);
    let (s, _, r) = call(&w, &mut owner, "POST", "/api/auth/logout", "{}", T0 + 4);
    assert_eq!(s, 200);
    assert!(r.cookies[0].contains("Max-Age=0"));
    let (s, _, r) = call(&w, &mut owner, "GET", "/api/auth/session", "", T0 + 5);
    assert_eq!(s, 401);
    assert_eq!(r.headers[0].1, "Bearer realm=\"cowork\"");
}

/// #1483: the profile's session list shows only sessions that can still sign in (the same rule
/// authenticate applies), removes the dead rows of this account, shows when each live one ends
/// (the earlier of its absolute and idle limits), and never touches another account's rows.
#[test]
fn profile_lists_only_sessions_that_can_still_sign_in() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let w = world(false);
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    let live_hash = server_auth::js::digest(owner.session.as_deref().unwrap());
    // Synthetic rows: one dead for five weeks (absolute limit passed), one idle past the idle limit.
    let insert = |hash: &str, user: &str, created: i64, seen: i64, expires: i64| {
        w.node
            .execute(
                "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,'csrf',?3,?4,?5,'Synthetic Browser','127.0.0.1')",
                (hash, user, created, seen, expires),
            )
            .unwrap();
    };
    insert(
        "stale-five-weeks-1483",
        &id,
        T0 - 35 * DAY,
        T0 - 35 * DAY,
        T0 - 5 * DAY,
    );
    insert(
        "idle-eight-days-1483",
        &id,
        T0 - 10 * DAY,
        T0 - 8 * DAY,
        T0 + 20 * DAY,
    );
    // Another account's dead row: this account's listing must not remove it.
    w.node
        .execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES('other-1483','Other','other-1483','Other','member','synthetic','wa-other-1483',?1,?1)",
            [T0],
        )
        .unwrap();
    insert(
        "other-stale-1483",
        "other-1483",
        T0 - 35 * DAY,
        T0 - 35 * DAY,
        T0 - 5 * DAY,
    );

    let (s, v, _) = call(&w, &mut owner, "GET", "/api/profile", "", T0 + DAY);
    assert_eq!(s, 200);
    let listed: Vec<&str> = v["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        listed,
        vec![live_hash.as_str()],
        "only the live session is listed"
    );
    assert_eq!(v["sessions"][0]["current"], true);
    // The live session ends at the earlier of its absolute limit and its idle limit.
    let ends: i64 = w
        .node
        .query_row(
            "SELECT MIN(expires_at,last_seen_at+604800000) FROM sessions WHERE id_hash=?1",
            [&live_hash],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v["sessions"][0]["expiresAt"].as_i64(), Some(ends));
    assert!(ends > T0 + DAY, "a live session ends in the future");
    // The dead rows of this account are removed, not just hidden; the other account's row is kept.
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM sessions WHERE id_hash='stale-five-weeks-1483'"
        ),
        0
    );
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM sessions WHERE id_hash='idle-eight-days-1483'"
        ),
        0
    );
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM sessions WHERE id_hash='other-stale-1483'"
        ),
        1
    );
}

// noevia-web#231: a sign-in sweeps the account's dead sessions and keeps at most
// `MAX_SESSIONS_PER_ACCOUNT` of them (the one it opens included).
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn add_user(w: &World, id: &str) {
    w.node
        .execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,?1,'member','synthetic',?2,?3,?3)",
            (id, format!("wa-{id}"), T0),
        )
        .unwrap();
}

fn add_session(w: &World, hash: &str, user: &str, created: i64, seen: i64, expires: i64) {
    w.node
        .execute(
            "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,'csrf',?3,?4,?5,'Synthetic Browser','127.0.0.1')",
            (hash, user, created, seen, expires),
        )
        .unwrap();
}

fn session_exists(w: &World, hash: &str) -> bool {
    w.node
        .query_row(
            "SELECT count(*) FROM sessions WHERE id_hash=?1",
            [hash],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
        == 1
}

fn password_sign_in(w: &World, ip: &str, now: i64) -> Browser {
    let mut b = Browser::new(ip);
    let body = format!(r#"{{"username":"owner","password":"{PASSWORD}"}}"#);
    let (s, _, r) = call(w, &mut b, "POST", "/api/auth/login/password", &body, now);
    assert_eq!(s, 200, "{}", r.body);
    b
}

#[test]
fn a_sign_in_keeps_the_newest_fifty_sessions_of_that_account_only() {
    let w = world(false);
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    let first = server_auth::js::digest(owner.session.as_deref().unwrap());
    // 306 more live sessions (307 in all, as on the QA account), each used a second before the last.
    for i in 0..306_i64 {
        let seen = T0 - 1_000 - i * 1_000;
        add_session(
            &w,
            &format!("auto-{i}"),
            &id,
            seen - 1_000,
            seen,
            T0 + 20 * DAY_MS,
        );
    }
    // Another account: sixty live sessions and a dead one. None may change.
    add_user(&w, "other-231");
    for i in 0..60_i64 {
        add_session(
            &w,
            &format!("other-live-{i}"),
            "other-231",
            T0 - 2 * DAY_MS,
            T0 - 2 * DAY_MS - i,
            T0 + 20 * DAY_MS,
        );
    }
    add_session(
        &w,
        "other-dead",
        "other-231",
        T0 - 40 * DAY_MS,
        T0 - 40 * DAY_MS,
        T0 - 10 * DAY_MS,
    );
    let mine = format!("SELECT count(*) FROM sessions WHERE user_id='{id}'");
    assert_eq!(count(&w, &mine), 307);

    let b = password_sign_in(&w, "198.51.100.8", T0 + 5_000);
    let new = server_auth::js::digest(b.session.as_deref().unwrap());

    assert_eq!(count(&w, &mine), 50, "the account is held to fifty");
    assert!(session_exists(&w, &new), "the new session stays");
    assert!(
        session_exists(&w, &first),
        "the newest of the old sessions stays"
    );
    for i in 0..48 {
        assert!(
            session_exists(&w, &format!("auto-{i}")),
            "auto-{i} is among the newest"
        );
    }
    for i in [48, 49, 100, 305] {
        assert!(
            !session_exists(&w, &format!("auto-{i}")),
            "auto-{i} is among the least recently used"
        );
    }
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM sessions WHERE user_id='other-231'"
        ),
        61,
        "another account's sessions are untouched, dead or alive"
    );
}

#[test]
fn the_session_a_sign_in_opens_is_never_dropped_even_when_it_is_the_oldest() {
    let w = world(false);
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    // Sixty sessions whose last use is later than the clock the sign-in runs at.
    for i in 0..60_i64 {
        let seen = T0 + DAY_MS + i * 1_000;
        add_session(&w, &format!("later-{i}"), &id, T0, seen, T0 + 20 * DAY_MS);
    }
    let b = password_sign_in(&w, "198.51.100.8", T0 + 1);
    let new = server_auth::js::digest(b.session.as_deref().unwrap());
    assert!(session_exists(&w, &new), "the new session is kept");
    assert_eq!(
        count(
            &w,
            &format!("SELECT count(*) FROM sessions WHERE user_id='{id}'")
        ),
        50
    );
    // The 49 most recently used of the rest stay; the least recently used go.
    assert!(session_exists(&w, "later-59"));
    assert!(session_exists(&w, "later-11"));
    assert!(!session_exists(&w, "later-10"));
    assert!(!session_exists(&w, "later-0"));
}

#[test]
fn idle_sessions_are_refused_and_swept_while_a_recently_used_one_signs_in() {
    let w = world(false);
    let mut owner = Browser::new("198.51.100.7");
    let id = setup(&w, &mut owner);
    // Used six days ago: inside the idle limit (seven days). Used eight days ago: outside it.
    for (raw, seen) in [("raw-six", T0 - 6 * DAY_MS), ("raw-eight", T0 - 8 * DAY_MS)] {
        add_session(
            &w,
            &server_auth::js::digest(raw),
            &id,
            seen - DAY_MS,
            seen,
            T0 + 20 * DAY_MS,
        );
    }
    let mut six = Browser {
        session: Some("raw-six".into()),
        csrf: None,
        ip: "198.51.100.9".into(),
        ..Browser::default()
    };
    let mut eight = Browser {
        session: Some("raw-eight".into()),
        csrf: None,
        ip: "198.51.100.9".into(),
        ..Browser::default()
    };
    assert_eq!(
        call(&w, &mut six, "GET", "/api/auth/session", "", T0).0,
        200
    );
    assert_eq!(
        call(&w, &mut eight, "GET", "/api/auth/session", "", T0).0,
        401
    );
    // The next sign-in sweeps the idle row and leaves the one still in use.
    password_sign_in(&w, "198.51.100.8", T0 + 10);
    assert!(!session_exists(&w, &server_auth::js::digest("raw-eight")));
    assert!(session_exists(&w, &server_auth::js::digest("raw-six")));
    assert_eq!(
        call(&w, &mut six, "GET", "/api/auth/session", "", T0 + 20).0,
        200
    );
}

#[test]
fn the_sessions_list_marks_the_requesting_session_as_current() {
    let w = world(false);
    let mut a = Browser::new("198.51.100.7");
    setup(&w, &mut a);
    let mut b = password_sign_in(&w, "198.51.100.8", T0 + 100);
    let a_id = server_auth::js::digest(a.session.as_deref().unwrap());
    let b_id = server_auth::js::digest(b.session.as_deref().unwrap());
    for (who, mine, other) in [(&mut a, &a_id, &b_id), (&mut b, &b_id, &a_id)] {
        let (s, v, _) = call(&w, who, "GET", "/api/profile", "", T0 + 200);
        assert_eq!(s, 200);
        let list = v["sessions"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        for entry in list {
            let id = entry["id"].as_str().unwrap();
            if id == mine {
                assert_eq!(entry["current"], true, "the caller's own entry");
            } else {
                assert_eq!(id, other);
                assert_eq!(entry["current"], false, "the other caller's entry");
            }
        }
    }
}

#[test]
fn password_sign_in_and_its_limits() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let mut b = Browser::new("10.0.0.9");
    let wrong = r#"{"username":"OWNER","password":"not the password at all"}"#;
    for _ in 0..5 {
        let (s, _, _) = call(&w, &mut b, "POST", "/api/auth/login/password", wrong, T0);
        assert_eq!(s, 401);
    }
    // The sixth attempt for this address and username is refused even with the right password.
    let right = format!(r#"{{"username":"owner","password":"{PASSWORD}"}}"#);
    let (s, _, _) = call(&w, &mut b, "POST", "/api/auth/login/password", &right, T0);
    assert_eq!(s, 429);
    // Another client address has its own bucket (the front sees real peers: noevia#1245).
    let mut c = Browser::new("10.0.0.10");
    let (s, v, _) = call(&w, &mut c, "POST", "/api/auth/login/password", &right, T0);
    assert_eq!(s, 200);
    assert_eq!(v["user"]["username"], "Owner");
    // After the window the first address signs in again.
    let (s, _, _) = call(
        &w,
        &mut b,
        "POST",
        "/api/auth/login/password",
        &right,
        T0 + 15 * 60 * 1000 + 1,
    );
    assert_eq!(s, 200);
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action='auth.password'"
        ),
        2
    );
}

/// noevia-rs#517: the `invite.create` audit records the role the invitation grants. A role
/// other than "admin" (a junk string, a number, null) creates a member invitation and is
/// logged as "member", never as the raw request value.
#[test]
fn invitation_audit_records_the_stored_role() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let cases = [
        (r#"{"role":"QA-junk-role"}"#, "member"),
        (r#"{"role":5}"#, "member"),
        (r#"{"role":null}"#, "member"),
        (r#"{}"#, "member"),
        (r#"{"role":"admin"}"#, "admin"),
    ];
    for (i, (body, want)) in cases.into_iter().enumerate() {
        let (s, v, _) = call(
            &w,
            &mut owner,
            "POST",
            "/api/admin/invitations",
            body,
            T0 + i as i64,
        );
        assert_eq!(s, 201, "{body}");
        let token = v["token"].as_str().unwrap().to_string();
        let stored: String = w
            .node
            .query_row(
                "SELECT role FROM invitations WHERE token_hash=?1",
                [server_auth::js::digest(&token)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, want, "{body}");
        let detail: String = w
            .node
            .query_row(
                "SELECT detail FROM audit_events WHERE action='invite.create' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(detail, format!(r#"{{"role":"{want}"}}"#), "{body}");
    }
}

#[test]
fn invitations_disable_and_recovery() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    let owner_id = setup(&w, &mut owner);
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/admin/invitations",
        r#"{"role":"member"}"#,
        T0,
    );
    assert_eq!(s, 201);
    let token = v["token"].as_str().unwrap().to_string();
    let mut member = Browser::new("10.0.0.2");
    let body = format!(r#"{{"token":"{token}","username":"Member","password":"{PASSWORD}"}}"#);
    let (s, v, _) = call(
        &w,
        &mut member,
        "POST",
        "/api/auth/invitations/accept",
        &body,
        T0 + 1,
    );
    assert_eq!(s, 201);
    let member_id = v["user"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["user"]["role"], "member");
    // Single use.
    let (s, _, _) = call(
        &w,
        &mut Browser::new("10.0.0.3"),
        "POST",
        "/api/auth/invitations/accept",
        &body,
        T0 + 2,
    );
    assert_eq!(s, 400);
    // Members are not administrators.
    let (s, v, _) = call(&w, &mut member, "GET", "/api/admin/users", "", T0 + 3);
    assert_eq!(
        (s, v["error"].clone()),
        (403, "administrator required".into())
    );
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/admin/users", "", T0 + 3);
    assert_eq!(v["users"].as_array().unwrap().len(), 2);
    // The last administrator cannot be disabled; the member can, and is signed out.
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        &format!("/api/admin/users/{owner_id}/disabled"),
        r#"{"disabled":true}"#,
        T0 + 4,
    );
    assert_eq!(
        (s, v["error"].clone()),
        (400, "cannot disable the last administrator".into())
    );
    let (s, _, _) = call(
        &w,
        &mut owner,
        "PUT",
        &format!("/api/admin/users/{member_id}/disabled"),
        r#"{"disabled":true}"#,
        T0 + 4,
    );
    assert_eq!(s, 200);
    let (s, _, _) = call(&w, &mut member, "GET", "/api/profile", "", T0 + 5);
    assert_eq!(s, 401);
    let (s, _, _) = call(
        &w,
        &mut owner,
        "PUT",
        &format!("/api/admin/users/{member_id}/disabled"),
        r#"{"disabled":false}"#,
        T0 + 6,
    );
    assert_eq!(s, 200);
    // A recovery link replaces the password and revokes every other credential.
    let mut again = Browser::new("10.0.0.2");
    let login = format!(r#"{{"username":"member","password":"{PASSWORD}"}}"#);
    assert_eq!(
        call(
            &w,
            &mut again,
            "POST",
            "/api/auth/login/password",
            &login,
            T0 + 7
        )
        .0,
        200
    );
    let (s, _, _) = call(
        &w,
        &mut again,
        "POST",
        "/api/profile/app-passwords",
        r#"{"name":"Phone","scope":"lan"}"#,
        T0 + 8,
    );
    assert_eq!(s, 201);
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        &format!("/api/admin/users/{member_id}/recovery"),
        "",
        T0 + 9,
    );
    assert_eq!(s, 201);
    let rec = v["token"].as_str().unwrap().to_string();
    let (s, v, _) = call(
        &w,
        &mut Browser::new("10.0.0.4"),
        "POST",
        "/api/auth/recovery/complete",
        &format!(r#"{{"token":"{rec}","password":"short"}}"#),
        T0 + 10,
    );
    assert_eq!(
        (s, v["error"].clone()),
        (400, "password must be 12-128 characters".into())
    );
    let new_pw = "a brand new synthetic password";
    let (s, _, _) = call(
        &w,
        &mut Browser::new("10.0.0.4"),
        "POST",
        "/api/auth/recovery/complete",
        &format!(r#"{{"token":"{rec}","password":"{new_pw}"}}"#),
        T0 + 11,
    );
    assert_eq!(s, 200);
    assert_eq!(
        count(
            &w,
            &format!("SELECT count(*) FROM sessions WHERE user_id='{member_id}'")
        ),
        0
    );
    assert_eq!(
        count(
            &w,
            &format!("SELECT count(*) FROM app_passwords WHERE user_id='{member_id}'")
        ),
        0
    );
    assert_eq!(
        count(
            &w,
            &format!("SELECT credential_epoch FROM users WHERE id='{member_id}'")
        ),
        1
    );
    let detail: String = w
        .node
        .query_row(
            "SELECT detail FROM audit_events WHERE action='recovery.complete'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        detail,
        r#"{"revoked":{"recoveries":0,"passkeys":0,"appPasswords":1,"diaryConnectors":0}}"#
    );
    let (s, _, _) = call(&w, &mut again, "GET", "/api/profile", "", T0 + 12);
    assert_eq!(s, 401);
    let login = format!(r#"{{"username":"member","password":"{new_pw}"}}"#);
    assert_eq!(
        call(
            &w,
            &mut Browser::new("10.0.0.5"),
            "POST",
            "/api/auth/login/password",
            &login,
            T0 + 13
        )
        .0,
        200
    );
}

#[test]
fn app_passwords_appearance_and_records() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    let id = setup(&w, &mut owner);
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/profile/app-passwords",
        r#"{"name":" Phone ","scope":"lan"}"#,
        T0,
    );
    assert_eq!(s, 201);
    assert_eq!(v["name"], "Phone");
    let pw = v["password"].as_str().unwrap().to_string();
    let app_id = v["id"].as_str().unwrap().to_string();
    assert!(pw.starts_with(&format!("nv_dav_{app_id}.")));
    // The stored hash verifies the password (what the DAV listener checks).
    let hash: String = w
        .node
        .query_row("SELECT password_hash FROM app_passwords", [], |r| r.get(0))
        .unwrap();
    assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
    assert!(server_auth::password::verify(&hash, &pw));
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/profile/app-passwords",
        r#"{"name":"","scope":"lan"}"#,
        T0,
    );
    assert_eq!(
        (s, v["error"].clone()),
        (400, "Use a device name of 1–80 characters.".into())
    );
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/profile/app-passwords", "", T0);
    assert_eq!(v["appPasswords"][0]["id"], app_id.as_str());
    assert_eq!(v["sharingAvailable"], false);
    let (s, _, _) = call(
        &w,
        &mut owner,
        "DELETE",
        &format!("/api/profile/app-passwords/{app_id}"),
        "",
        T0,
    );
    assert_eq!(s, 200);
    let (s, _, _) = call(
        &w,
        &mut owner,
        "DELETE",
        &format!("/api/profile/app-passwords/{app_id}"),
        "",
        T0,
    );
    assert_eq!(s, 404);
    // An id the front never issues is the generic 404 (contract corpus exchange 186), not Node's.
    let (s, v, _) = call(
        &w,
        &mut owner,
        "DELETE",
        "/api/profile/app-passwords/missing-app-password",
        "",
        T0,
    );
    assert_eq!((s, v["error"].clone()), (404, "not found".into()));
    // Appearance.
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/profile/appearance", "", T0);
    assert!(v.is_null());
    let (s, _, r) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/appearance",
        r#"{"dark":"iris","theme":"dark","light":"warm","x":1}"#,
        T0,
    );
    assert_eq!(
        (s, r.body.as_str()),
        (200, r#"{"theme":"dark","light":"warm","dark":"iris"}"#)
    );
    assert_eq!(
        call(&w, &mut owner, "DELETE", "/api/profile/appearance", "", T0).0,
        405
    );
    // Account records in users/<id>/, with the JS modules' key order.
    let (s, _, r) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"sendKey":"mod-enter"}"#,
        T0 + 1,
    );
    assert_eq!(s, 200, "{}", r.body);
    let file = std::fs::read_to_string(
        w.dir
            .path()
            .join("users")
            .join(&id)
            .join("account-preferences.json"),
    )
    .unwrap();
    assert_eq!(
        file,
        format!(
            r#"{{"notifications":{{"replyFinished":true,"approvalNeeded":true}},"sendKey":"mod-enter","locale":"system","updatedAt":{}}}"#,
            T0 + 1
        )
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"locale":"xx"}"#,
        T0 + 2,
    );
    assert_eq!(
        (s, v["error"].clone()),
        (400, "That format is not available.".into())
    );
    // #2478: the setup steps passed, in their own order, each once; absent until one is recorded.
    for (body, error) in [
        (r#"{"setupDone":"diary"}"#, "Send setup steps as a list."),
        (
            r#"{"setupDone":["diary","account"]}"#,
            "Unknown setup step.",
        ),
        (r#"{"setupDone":["diary",1]}"#, "Unknown setup step."),
        (
            r#"{"setupDone":["diary","diary","diary","diary","diary","diary","diary","diary","diary","diary","diary"]}"#,
            "Send setup steps as a list.",
        ),
    ] {
        let (s, v, _) = call(
            &w,
            &mut owner,
            "PUT",
            "/api/account/preferences",
            body,
            T0 + 2,
        );
        assert_eq!((s, v["error"].clone()), (400, error.into()), "{body}");
    }
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"setupDone":["prefs","diary","diary"]}"#,
        T0 + 2,
    );
    assert_eq!(s, 200);
    assert_eq!(v["setupDone"], serde_json::json!(["diary", "prefs"]));
    assert_eq!(v["sendKey"], "mod-enter", "the other choices are kept");
    let (s, v, _) = call(
        &w,
        &mut owner,
        "GET",
        "/api/account/preferences",
        "",
        T0 + 2,
    );
    assert_eq!(
        (s, v["setupDone"].clone()),
        (200, serde_json::json!(["diary", "prefs"]))
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"setupDone":[]}"#,
        T0 + 2,
    );
    assert_eq!(s, 200);
    assert!(
        v.get("setupDone").is_none(),
        "an empty list reads as before"
    );
    // L38 F8: the saved tool choices persist, merge by list, and are absent from the file until set.
    let prefs_file = w
        .dir
        .path()
        .join("users")
        .join(&id)
        .join("account-preferences.json");
    assert!(!std::fs::read_to_string(&prefs_file)
        .unwrap()
        .contains("tools"));
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"tools":{"personal":["nextcloud-notes","nextcloud-notes","gdrive"],"off":["offline-wikipedia"]}}"#,
        T0 + 2,
    );
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["tools"],
        serde_json::json!({"personal":["nextcloud-notes","gdrive"],"off":["offline-wikipedia"]})
    );
    // A later, unrelated save and a list sent alone keep the other list.
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"sendKey":"enter"}"#,
        T0 + 2,
    );
    assert_eq!(s, 200);
    assert_eq!(
        v["tools"]["personal"],
        serde_json::json!(["nextcloud-notes", "gdrive"])
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"tools":{"off":["web-search"]}}"#,
        T0 + 2,
    );
    assert_eq!(s, 200);
    assert_eq!(
        v["tools"],
        serde_json::json!({"personal":["nextcloud-notes","gdrive"],"off":["web-search"]})
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "GET",
        "/api/account/preferences",
        "",
        T0 + 2,
    );
    assert_eq!(
        (s, v["tools"]["off"].clone()),
        (200, serde_json::json!(["web-search"]))
    );
    let saved = server_account::tool_prefs(prefs_file.parent().unwrap());
    assert_eq!(saved.personal, vec!["nextcloud-notes", "gdrive"]);
    assert_eq!(saved.off, vec!["web-search"]);
    for (body, error) in [
        (r#"{"tools":"all"}"#, "Send tool choices as an object."),
        (r#"{"tools":["diary"]}"#, "Send tool choices as an object."),
        (
            r#"{"tools":{"personal":"diary"}}"#,
            "Send personal as a list of tool ids.",
        ),
        (
            r#"{"tools":{"personal":["Diary Box"]}}"#,
            "Send personal as a list of tool ids.",
        ),
        (
            r#"{"tools":{"off":["core"]}}"#,
            "The core tools cannot be turned off.",
        ),
        (r#"{"tools":{"mail":[]}}"#, "Unknown tool choice: mail."),
    ] {
        let (s, v, _) = call(
            &w,
            &mut owner,
            "PUT",
            "/api/account/preferences",
            body,
            T0 + 2,
        );
        assert_eq!((s, v["error"].clone()), (400, error.into()), "{body}");
    }
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/preferences",
        r#"{"tools":{"personal":[],"off":[]}}"#,
        T0 + 2,
    );
    assert_eq!(s, 200);
    assert!(v.get("tools").is_none(), "empty lists read as before");
    assert!(!std::fs::read_to_string(&prefs_file)
        .unwrap()
        .contains("tools"));
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/memory",
        r#"{"memories":["  likes   tea ","likes tea",""]}"#,
        T0 + 3,
    );
    assert_eq!(
        (s, v["memories"].clone()),
        (200, serde_json::json!(["likes tea"]))
    );
    let (s, _, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/memory",
        r#"{"memories":[]}"#,
        T0 + 4,
    );
    assert_eq!(s, 200);
    assert!(!w
        .dir
        .path()
        .join("users")
        .join(&id)
        .join("account-memory.json")
        .exists());
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/instructions",
        r#"{"text":" Be brief. ","style":"concise","language":"Norwegian"}"#,
        T0 + 5,
    );
    assert_eq!(s, 200);
    assert_eq!(v["text"], "Be brief.");
    assert_eq!(v["advanced"]["tone"], "auto");
    assert_eq!(v["maxChars"], 4000);
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/account/instructions",
        "not json",
        T0 + 6,
    );
    assert_eq!((s, v["error"].clone()), (400, "invalid JSON".into()));
    let (s, _, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/features",
        r#"{"diaryEnabled":0}"#,
        T0 + 7,
    );
    assert_eq!(s, 200);
    assert_eq!(
        count(
            &w,
            &format!("SELECT diary_enabled FROM user_features WHERE user_id='{id}'")
        ),
        0
    );
}

#[test]
fn a_passkey_registers_and_signs_in() {
    use p256::ecdsa::signature::Signer;
    use passkey::cbor::{encode, Cbor};
    use sha2::Digest;
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/passkeys/register/options",
        "{}",
        T0,
    );
    assert_eq!(s, 200);
    let rp = v["options"]["rp"]["id"].as_str().unwrap().to_string();
    assert_eq!(rp, "noevia.example.test");
    assert_eq!(
        v["options"]["authenticatorSelection"]["requireResidentKey"],
        false
    );
    let challenge = v["options"]["challenge"].as_str().unwrap().to_string();
    let token = v["challengeToken"].as_str().unwrap().to_string();
    let sk = p256::ecdsa::SigningKey::random(&mut rand_core::OsRng);
    let pt = sk.verifying_key().to_encoded_point(false);
    let key = encode(&Cbor::Map(vec![
        (Cbor::Num(1.0), Cbor::Num(2.0)),
        (Cbor::Num(3.0), Cbor::Num(-7.0)),
        (Cbor::Num(-1.0), Cbor::Num(1.0)),
        (Cbor::Num(-2.0), Cbor::Bytes(pt.x().unwrap().to_vec())),
        (Cbor::Num(-3.0), Cbor::Bytes(pt.y().unwrap().to_vec())),
    ]));
    let cred_id = [9u8; 16];
    let mut ad = sha2::Sha256::digest(rp.as_bytes()).to_vec();
    ad.push(0x45);
    ad.extend([0, 0, 0, 0]);
    ad.extend([0u8; 16]);
    ad.extend([0, 16]);
    ad.extend(cred_id);
    ad.extend(&key);
    let ao = encode(&Cbor::Map(vec![
        (Cbor::Text("fmt".into()), Cbor::Text("none".into())),
        (Cbor::Text("attStmt".into()), Cbor::Map(vec![])),
        (Cbor::Text("authData".into()), Cbor::Bytes(ad)),
    ]));
    let b64 = passkey::b64::from_buffer;
    let cdj = b64(format!(
        r#"{{"type":"webauthn.create","challenge":"{challenge}","origin":"{ORIGIN}"}}"#
    )
    .as_bytes());
    let id = b64(&cred_id);
    let body = serde_json::json!({"challengeToken": token, "name": "Laptop", "response": {"id": id, "rawId": id, "type": "public-key",
        "response": {"clientDataJSON": cdj, "attestationObject": b64(&ao), "transports": ["internal"]}}});
    let (s, v, r) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/passkeys/register/verify",
        &body.to_string(),
        T0 + 1,
    );
    assert_eq!(s, 200, "{}", r.body);
    assert_eq!(v["verified"], true);
    // The same challenge token is single use.
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/passkeys/register/verify",
        &body.to_string(),
        T0 + 2,
    );
    assert_eq!(
        (s, v["error"].clone()),
        (400, "registration challenge expired".into())
    );
    let stored: (String, Vec<u8>, String) = w
        .node
        .query_row(
            "SELECT rp_id, public_key, transports FROM passkeys",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (stored.0.as_str(), stored.1, stored.2.as_str()),
        ("noevia.example.test", key, r#"["internal"]"#)
    );
    // Sign in with it, from another browser.
    let mut anon = Browser::new("10.0.0.7");
    let (s, v, _) = call(
        &w,
        &mut anon,
        "POST",
        "/api/auth/login/passkey/options",
        r#"{"username":"owner"}"#,
        T0 + 3,
    );
    assert_eq!(s, 200);
    let list = v["options"]["allowCredentials"].as_array().unwrap();
    assert_eq!(list.len(), 5, "padded with decoys");
    assert!(list.iter().any(|c| c["id"] == id.as_str()));
    let challenge = v["options"]["challenge"].as_str().unwrap().to_string();
    let token = v["challengeToken"].as_str().unwrap().to_string();
    let mut ad = sha2::Sha256::digest(rp.as_bytes()).to_vec();
    ad.push(0x05);
    ad.extend([0, 0, 0, 1]);
    let cdj = b64(format!(
        r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"{ORIGIN}"}}"#
    )
    .as_bytes());
    let mut base = ad.clone();
    base.extend(sha2::Sha256::digest(passkey::b64::to_buffer(&cdj)));
    let sig: p256::ecdsa::Signature = sk.sign(&base);
    let body = serde_json::json!({"challengeToken": token, "response": {"id": id, "rawId": id, "type": "public-key",
        "response": {"clientDataJSON": cdj, "authenticatorData": b64(&ad), "signature": b64(sig.to_der().as_bytes())}}});
    let (s, v, r) = call(
        &w,
        &mut anon,
        "POST",
        "/api/auth/login/passkey/verify",
        &body.to_string(),
        T0 + 4,
    );
    assert_eq!(s, 200, "{}", r.body);
    assert_eq!(v["user"]["username"], "Owner");
    assert_eq!(count(&w, "SELECT counter FROM passkeys"), 1);
    // A replay of the same assertion is refused (the challenge is gone).
    let (s, _, _) = call(
        &w,
        &mut Browser::new("10.0.0.8"),
        "POST",
        "/api/auth/login/passkey/verify",
        &body.to_string(),
        T0 + 5,
    );
    assert_eq!(s, 401);
    // The only remaining sign-in methods: the password stays, so the passkey can go.
    let (s, _, _) = call(
        &w,
        &mut owner,
        "DELETE",
        &format!("/api/auth/passkeys/{id}"),
        "",
        T0 + 6,
    );
    assert_eq!(s, 200);
}

#[test]
fn device_sign_in_rotates_and_detects_reuse() {
    let w = world(true);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let mut app = Browser::new("10.0.0.20");
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/code",
        r#"{"client_name":"Synthetic\u0000Mac"}"#,
        T0,
    );
    assert_eq!(s, 200);
    assert_eq!(v["verification_uri"], format!("{ORIGIN}/device"));
    let device_code = v["device_code"].as_str().unwrap().to_string();
    let user_code = v["user_code"].as_str().unwrap().to_string();
    let poll = format!(
        r#"{{"grant_type":"urn:ietf:params:oauth:grant-type:device_code","device_code":"{device_code}"}}"#
    );
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &poll,
        T0 + 1,
    );
    assert_eq!(
        (s, v["error"].clone()),
        (400, "authorization_pending".into())
    );
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &poll,
        T0 + 2,
    );
    assert_eq!((s, v["error"].clone()), (400, "slow_down".into()));
    let (s, v, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/device/lookup",
        &format!(r#"{{"user_code":"{}"}}"#, user_code.to_lowercase()),
        T0 + 3,
    );
    assert_eq!(s, 200);
    assert_eq!(v["clientName"], "Synthetic Mac");
    let (s, _, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/device/approve",
        &format!(r#"{{"user_code":"{user_code}","approve":true}}"#),
        T0 + 4,
    );
    assert_eq!(s, 200);
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &poll,
        T0 + 20_000,
    );
    assert_eq!(s, 200);
    let refresh = v["refresh_token"].as_str().unwrap().to_string();
    assert!(v["access_token"].as_str().unwrap().starts_with("nva_"));
    // The device code is single use.
    let (s, _, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &poll,
        T0 + 30_000,
    );
    assert_eq!(s, 400);
    let rot = |t: &str| format!(r#"{{"grant_type":"refresh_token","refresh_token":"{t}"}}"#);
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &rot(&refresh),
        T0 + 40_000,
    );
    assert_eq!(s, 200);
    let next = v["refresh_token"].as_str().unwrap().to_string();
    // A retry with the old token inside the grace window, while its successor is unused, works once.
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &rot(&refresh),
        T0 + 50_000,
    );
    assert_eq!(s, 200);
    let after_grace = v["refresh_token"].as_str().unwrap().to_string();
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action='device.refresh_grace'"
        ),
        1
    );
    // The discarded successor presented later is reuse: the grant is revoked.
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &rot(&next),
        T0 + 60_000,
    );
    assert_eq!((s, v["error"].clone()), (400, "invalid_grant".into()));
    assert_eq!(count(&w, "SELECT count(*) FROM device_grants"), 0);
    let (s, _, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &rot(&after_grace),
        T0 + 70_000,
    );
    assert_eq!(s, 400);
}

#[test]
fn feature_off_hides_device_paths() {
    let w = world(false);
    let mut b = Browser::new("10.0.0.1");
    let (s, v, _) = call(&w, &mut b, "POST", "/api/auth/device/code", "{}", T0);
    assert_eq!((s, v["error"].clone()), (404, "not found".into()));
}

/// A P-256 passkey made outside the routes (as a row Node stored), and an assertion for it.
struct Key {
    sk: p256::ecdsa::SigningKey,
    id: String,
}

fn stored_key(w: &World, user_id: &str, rp_id: Option<&str>) -> Key {
    use passkey::cbor::{encode, Cbor};
    let sk = p256::ecdsa::SigningKey::random(&mut rand_core::OsRng);
    let pt = sk.verifying_key().to_encoded_point(false);
    let cose = encode(&Cbor::Map(vec![
        (Cbor::Num(1.0), Cbor::Num(2.0)),
        (Cbor::Num(3.0), Cbor::Num(-7.0)),
        (Cbor::Num(-1.0), Cbor::Num(1.0)),
        (Cbor::Num(-2.0), Cbor::Bytes(pt.x().unwrap().to_vec())),
        (Cbor::Num(-3.0), Cbor::Bytes(pt.y().unwrap().to_vec())),
    ]));
    let id = passkey::b64::from_buffer(&server_account::util::random_bytes(16));
    w.node
        .execute(
            "INSERT INTO passkeys(id,user_id,name,public_key,webauthn_user_id,counter,device_type,backed_up,transports,created_at,rp_id) VALUES(?1,?2,'Old',?3,'w',0,'multiDevice',1,'[\"internal\"]',1,?4)",
            (&id, user_id, &cose, rp_id),
        )
        .unwrap();
    Key { sk, id }
}

fn sign_in(w: &World, key: &Key, rp: &str, origin: &str, now: i64) -> (u16, String) {
    use p256::ecdsa::signature::Signer;
    use sha2::Digest;
    let mut anon = Browser::new("10.0.0.30");
    let (s, v, _) = call(
        w,
        &mut anon,
        "POST",
        "/api/auth/login/passkey/options",
        r#"{"username":"owner"}"#,
        now,
    );
    assert_eq!(s, 200);
    assert_eq!(v["options"]["rpId"], rp, "the ceremony's RP ID");
    let challenge = v["options"]["challenge"].as_str().unwrap().to_string();
    let token = v["challengeToken"].as_str().unwrap().to_string();
    let b64 = passkey::b64::from_buffer;
    let mut ad = sha2::Sha256::digest(rp.as_bytes()).to_vec();
    ad.push(0x05);
    ad.extend([0, 0, 0, 0]);
    let cdj = b64(format!(
        r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"{origin}"}}"#
    )
    .as_bytes());
    let mut base = ad.clone();
    base.extend(sha2::Sha256::digest(passkey::b64::to_buffer(&cdj)));
    let sig: p256::ecdsa::Signature = key.sk.sign(&base);
    let body = serde_json::json!({"challengeToken": token, "response": {"id": key.id, "rawId": key.id, "type": "public-key",
        "response": {"clientDataJSON": cdj, "authenticatorData": b64(&ad), "signature": b64(sig.to_der().as_bytes())}}});
    let (s, _, r) = call(
        w,
        &mut anon,
        "POST",
        "/api/auth/login/passkey/verify",
        &body.to_string(),
        now + 1,
    );
    (s, r.body)
}

#[test]
fn legacy_and_renamed_passkeys_keep_signing_in() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    let uid = setup(&w, &mut owner);
    // rp_id NULL (a row from before passkeys remembered their RP): the current RP ID.
    let legacy = stored_key(&w, &uid, None);
    assert_eq!(
        sign_in(&w, &legacy, "noevia.example.test", ORIGIN, T0).0,
        200
    );
    // Renamed site: the only passkey was made under the old name. The ceremony uses that RP ID and
    // the old address is still an accepted origin (previous_origins).
    w.node.execute("DELETE FROM passkeys", []).unwrap();
    w.node
        .execute(
            "INSERT INTO settings VALUES('previous_origins','[\"https://old.example.test\"]')",
            [],
        )
        .unwrap();
    let old = stored_key(&w, &uid, Some("old.example.test"));
    let (s, body) = sign_in(
        &w,
        &old,
        "old.example.test",
        "https://old.example.test",
        T0 + 10,
    );
    assert_eq!(s, 200, "{body}");
    // The wrong RP for that key is refused.
    let (s, _) = {
        let mut anon = Browser::new("10.0.0.31");
        let (_, v, _) = call(
            &w,
            &mut anon,
            "POST",
            "/api/auth/login/passkey/options",
            r#"{"username":"owner"}"#,
            T0 + 20,
        );
        assert_eq!(v["options"]["rpId"], "old.example.test");
        sign_in_with_rp(&w, &old, "noevia.example.test", ORIGIN, T0 + 30)
    };
    assert_eq!(s, 401);
}

fn sign_in_with_rp(w: &World, key: &Key, signed_rp: &str, origin: &str, now: i64) -> (u16, String) {
    use p256::ecdsa::signature::Signer;
    use sha2::Digest;
    let mut anon = Browser::new("10.0.0.32");
    let (_, v, _) = call(
        w,
        &mut anon,
        "POST",
        "/api/auth/login/passkey/options",
        r#"{"username":"owner"}"#,
        now,
    );
    let challenge = v["options"]["challenge"].as_str().unwrap().to_string();
    let token = v["challengeToken"].as_str().unwrap().to_string();
    let b64 = passkey::b64::from_buffer;
    let mut ad = sha2::Sha256::digest(signed_rp.as_bytes()).to_vec();
    ad.push(0x05);
    ad.extend([0, 0, 0, 0]);
    let cdj = b64(format!(
        r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"{origin}"}}"#
    )
    .as_bytes());
    let mut base = ad.clone();
    base.extend(sha2::Sha256::digest(passkey::b64::to_buffer(&cdj)));
    let sig: p256::ecdsa::Signature = key.sk.sign(&base);
    let body = serde_json::json!({"challengeToken": token, "response": {"id": key.id, "rawId": key.id, "type": "public-key",
        "response": {"clientDataJSON": cdj, "authenticatorData": b64(&ad), "signature": b64(sig.to_der().as_bytes())}}});
    let (s, _, r) = call(
        w,
        &mut anon,
        "POST",
        "/api/auth/login/passkey/verify",
        &body.to_string(),
        now + 1,
    );
    (s, r.body)
}

#[test]
fn cookie_writes_without_an_origin_need_a_same_origin_fetch_site() {
    // noevia-rs#679. A session write whose Origin is missing is refused when Sec-Fetch-Site says it came
    // from elsewhere, and passes when it says same-origin. A cross-site Origin is refused as before. A
    // write with neither header (the archived NoeviaKit's password session) is refused too.
    let w = world(true);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let write = |b: &Browser, name: &str| {
        let mut b = b.clone();
        let body = format!(r#"{{"displayName":"{name}"}}"#);
        let (s, v, _) = call(&w, &mut b, "PATCH", "/api/profile", &body, T0 + 2);
        (s, v["error"].clone())
    };
    for site in ["cross-site", "same-site", "none"] {
        let b = Browser {
            no_origin: true,
            fetch_site: Some(site.into()),
            ..owner.clone()
        };
        assert_eq!(
            write(&b, "qa-x"),
            (403, "invalid CSRF token".into()),
            "{site}"
        );
    }
    let same = Browser {
        no_origin: true,
        fetch_site: Some("same-origin".into()),
        ..owner.clone()
    };
    assert_eq!(write(&same, "qa-same").0, 200);
    let neither = Browser {
        no_origin: true,
        ..owner.clone()
    };
    assert_eq!(
        write(&neither, "qa-neither"),
        (403, "invalid CSRF token".into()),
        "neither Origin nor Sec-Fetch-Site"
    );
    // The same refusal on an empty Sec-Fetch-Site.
    let empty_site = Browser {
        no_origin: true,
        fetch_site: Some(String::new()),
        ..owner.clone()
    };
    assert_eq!(write(&empty_site, "qa-empty").0, 403);
    // A same-origin Origin alone passes.
    assert_eq!(write(&owner, "qa-origin-only").0, 200);
    let with_origin = Browser {
        fetch_site: Some("same-origin".into()),
        ..owner.clone()
    };
    assert_eq!(write(&with_origin, "qa-origin").0, 200);
    // A cross-site Origin is refused whatever Sec-Fetch-Site says.
    let mut evil = Browser {
        fetch_site: Some("same-origin".into()),
        ..owner.clone()
    };
    let req = Request {
        method: "PATCH".into(),
        path: "/api/profile".into(),
        creds: Creds {
            cookie: Some(format!(
                "cowork_session={}; cowork_csrf={}",
                evil.session.clone().unwrap(),
                evil.csrf.clone().unwrap()
            )),
            authorization: None,
            origin: Some("https://evil.example.test".into()),
            csrf: evil.csrf.take(),
            sec_fetch_site: evil.fetch_site.take(),
            method: "PATCH".into(),
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
        },
        user_agent: "synthetic-test".into(),
        content_type: "application/json".into(),
        client_ip: "10.0.0.1".into(),
        body: Body {
            bytes: br#"{"displayName":"qa-evil"}"#.to_vec(),
            over: false,
        },
    };
    let Outcome::Reply(r) = w.acct.handle(&req, T0 + 2) else {
        panic!("passed")
    };
    assert_eq!(r.status, 403);
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/profile", "", T0 + 3);
    assert_eq!(v["user"]["displayName"], "qa-origin");
}

/// The routes that answer before a sign-in ask the same question from the headers alone: with no Origin,
/// a `Sec-Fetch-Site` that is there must be `same-origin`. A client that sends neither (no browser) passes.
#[test]
fn open_writes_without_an_origin_need_a_same_origin_fetch_site_when_they_name_one() {
    let w = world(true);
    let mut owner = Browser::new("192.0.2.98");
    setup(&w, &mut owner);
    let from = |ip: &str, site: Option<&str>| Browser {
        no_origin: true,
        fetch_site: site.map(str::to_owned),
        ..Browser::new(ip)
    };
    let refused = (403, serde_json::Value::from("origin not allowed"));
    let paths = [
        "/api/setup/complete",
        "/api/auth/login/password",
        "/api/auth/login/mfa",
        "/api/auth/login/passkey/options",
        "/api/auth/login/passkey/verify",
        "/api/auth/invitations/accept",
        "/api/auth/recovery/complete",
        "/api/auth/device/code",
        "/api/auth/device/token",
    ];
    for (i, path) in paths.into_iter().enumerate() {
        let ip = format!("192.0.2.{i}");
        for site in ["cross-site", "same-site", "none", ""] {
            let (s, v, r) = call(&w, &mut from(&ip, Some(site)), "POST", path, "{}", T0 + 1);
            assert_eq!((s, v["error"].clone()), refused, "{path} {site:?}");
            assert!(r.cookies.is_empty(), "{path} {site:?}");
        }
        for site in [Some("same-origin"), None] {
            let (s, v, _) = call(&w, &mut from(&ip, site), "POST", path, "{}", T0 + 1);
            assert_ne!((s, v["error"].clone()), refused, "{path} {site:?}");
        }
    }
    // The device routes give the same answer before their body is read.
    let early = |site: Option<&str>| {
        let req = Request {
            method: "POST".into(),
            path: "/api/auth/device/code".into(),
            creds: Creds {
                sec_fetch_site: site.map(str::to_owned),
                method: "POST".into(),
                ..Creds::default()
            },
            user_agent: "synthetic-test".into(),
            content_type: "application/json".into(),
            client_ip: "192.0.2.99".into(),
            body: Body::default(),
        };
        match w.acct.device_preflight(&req, || T0 + 1) {
            server_account::DevicePreflight::Refused(reply) => reply.status,
            _ => 0,
        }
    };
    assert_eq!(early(Some("cross-site")), 403);
    assert_eq!(early(Some("same-origin")), 0);
    assert_eq!(early(None), 0);
}

#[test]
fn a_cookie_and_a_device_token_together_are_refused() {
    let w = world(true);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let req = Request {
        method: "GET".into(),
        path: "/api/auth/session".into(),
        creds: Creds {
            cookie: Some(format!("cowork_session={}", owner.session.clone().unwrap())),
            authorization: Some("Bearer nva_synthetic".into()),
            origin: None,
            csrf: None,
            sec_fetch_site: None,
            method: "GET".into(),
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
        },
        user_agent: String::new(),
        content_type: String::new(),
        client_ip: "10.0.0.1".into(),
        body: Body::default(),
    };
    let Outcome::Reply(r) = w.acct.handle(&req, T0) else {
        panic!("passed")
    };
    assert_eq!(
        (r.status, r.body.as_str()),
        (
            400,
            r#"{"error":"Send either a session cookie or a bearer token, not both.","code":"ambiguous_credentials"}"#
        )
    );
}

/// core dav-settings.cjs's table, as core creates it at boot.
const DAV_SETTINGS: &str = "CREATE TABLE IF NOT EXISTS dav_settings(user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('off','lan','public')), acknowledged_at INTEGER, updated_at INTEGER NOT NULL);";

fn lan_cleartext() -> server_account::DavEnv {
    server_account::DavEnv {
        port: 8090.0,
        ui_port: 8021.0,
        scope: Some("lan".into()),
        origin: Some("http://10.0.0.5:8090".into()),
        proxy_token_ok: false,
        host: None,
    }
}

// #1071: Settings -> Sharing is the front's, answer for answer with dav-settings.cjs.
#[test]
fn sharing_reports_and_saves_the_opt_in() {
    let w = world_with(false, lan_cleartext());
    w.node.execute_batch(DAV_SETTINGS).unwrap();
    let mut owner = Browser::new("10.0.0.1");
    let uid = setup(&w, &mut owner);
    let (s, _, r) = call(&w, &mut owner, "GET", "/api/profile/sharing", "", T0);
    assert_eq!(
        (s, r.body.as_str()),
        (
            200,
            r#"{"available":true,"scope":"off","endpointScope":"lan","cleartext":true,"port":8090,"url":"http://10.0.0.5:8090/dav/Owner/","eligible":true}"#
        )
    );
    for (body, msg) in [
        (r#"{"scope":"everyone"}"#, "Choose a sharing scope."),
        (
            r#"{"scope":"public"}"#,
            "This sharing scope is not configured by the operator.",
        ),
        (
            r#"{"scope":"lan"}"#,
            "Acknowledge that plain HTTP sends device credentials unencrypted.",
        ),
        (
            r#"{"scope":"lan","acknowledgeCleartext":"yes"}"#,
            "Acknowledge that plain HTTP sends device credentials unencrypted.",
        ),
        ("[]", "request body must be a JSON object"),
        ("{", "invalid JSON"),
    ] {
        let (s, v, _) = call(&w, &mut owner, "PUT", "/api/profile/sharing", body, T0 + 1);
        assert_eq!((s, v["error"].as_str()), (400, Some(msg)), "{body}");
    }
    assert_eq!(count(&w, "SELECT count(*) FROM dav_settings"), 0);
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"lan","acknowledgeCleartext":true}"#,
        T0 + 2,
    );
    assert_eq!((s, v["scope"].as_str()), (200, Some("lan")));
    assert_eq!(
        count(&w, &format!("SELECT count(*) FROM dav_settings WHERE user_id='{uid}' AND scope='lan' AND acknowledged_at={} AND updated_at={}", T0 + 2, T0 + 2)),
        1
    );
    assert_eq!(
        count(&w, &format!("SELECT count(*) FROM audit_events WHERE action='dav.sharing' AND actor_user_id='{uid}' AND target_user_id='{uid}' AND detail='{{\"scope\":\"lan\"}}'")),
        1
    );
    // Off never needs eligibility or an acknowledgement, and clears it.
    w.node
        .execute(
            "INSERT INTO storage_connections(user_id,kind,updated_at) VALUES(?1,'webdav',1)",
            [&uid],
        )
        .unwrap();
    let (_, v, _) = call(&w, &mut owner, "GET", "/api/profile/sharing", "", T0 + 3);
    assert_eq!(
        (v["scope"].as_str(), v["eligible"].as_bool()),
        (Some("lan"), Some(false))
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"lan","acknowledgeCleartext":true}"#,
        T0 + 4,
    );
    assert_eq!(
        (s, v["error"].as_str()),
        (
            400,
            Some("Sharing requires enabled Diary with server-held local storage.")
        )
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"off"}"#,
        T0 + 5,
    );
    assert_eq!((s, v["scope"].as_str()), (200, Some("off")));
    assert_eq!(
        count(&w, &format!("SELECT count(*) FROM dav_settings WHERE user_id='{uid}' AND scope='off' AND acknowledged_at IS NULL")),
        1
    );
}

// noevia#2142: only validation answers 400. A store failure is a 500 that does not show the
// database's own message, an oversized body keeps its 413, and the row and its audit event are one
// transaction (a failed audit leaves no opt-in behind).
#[test]
fn sharing_save_failures_are_500_without_the_driver_message_and_all_or_nothing() {
    let w = world_with(false, lan_cleartext());
    w.node.execute_batch(DAV_SETTINGS).unwrap();
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let save = r#"{"scope":"lan","acknowledgeCleartext":true}"#;

    // The audit insert fails: no sharing row either.
    w.node
        .execute_batch(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON audit_events WHEN NEW.action='dav.sharing'
             BEGIN SELECT RAISE(ABORT, 'synthetic driver detail audit'); END;",
        )
        .unwrap();
    let (s, v, r) = call(&w, &mut owner, "PUT", "/api/profile/sharing", save, T0 + 1);
    assert_eq!(
        (s, v["error"].as_str()),
        (500, Some("Internal error")),
        "{}",
        r.body
    );
    assert!(!r.body.contains("synthetic driver detail"), "{}", r.body);
    assert_eq!(count(&w, "SELECT count(*) FROM dav_settings"), 0);
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action='dav.sharing'"
        ),
        0
    );
    w.node.execute_batch("DROP TRIGGER fail_audit").unwrap();

    // The row write itself fails (a constraint, as a busy or read-only database would).
    w.node
        .execute_batch(
            "CREATE TRIGGER fail_row BEFORE INSERT ON dav_settings
             BEGIN SELECT RAISE(ABORT, 'synthetic driver detail row'); END;",
        )
        .unwrap();
    let (s, v, r) = call(&w, &mut owner, "PUT", "/api/profile/sharing", save, T0 + 2);
    assert_eq!(
        (s, v["error"].as_str()),
        (500, Some("Internal error")),
        "{}",
        r.body
    );
    assert!(!r.body.contains("synthetic driver detail"), "{}", r.body);
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action='dav.sharing'"
        ),
        0
    );
    w.node.execute_batch("DROP TRIGGER fail_row").unwrap();

    // The size refusal is 413, not 400.
    let big = format!(r#"{{"scope":"off","pad":"{}"}}"#, "a".repeat(1024 * 1024));
    let (s, v, _) = call(&w, &mut owner, "PUT", "/api/profile/sharing", &big, T0 + 3);
    assert_eq!(
        (s, v["error"].as_str()),
        (413, Some("Request exceeds size limit"))
    );

    // With the failures gone the same save works and writes both rows.
    let (s, v, _) = call(&w, &mut owner, "PUT", "/api/profile/sharing", save, T0 + 4);
    assert_eq!((s, v["scope"].as_str()), (200, Some("lan")));
    assert_eq!(count(&w, "SELECT count(*) FROM dav_settings"), 1);
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action='dav.sharing'"
        ),
        1
    );
}

#[test]
fn sharing_without_an_endpoint_or_a_table() {
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    // Before core created dav_settings: off, and nothing can be saved.
    let (s, _, r) = call(&w, &mut owner, "GET", "/api/profile/sharing", "", T0);
    assert_eq!(
        (s, r.body.as_str()),
        (
            200,
            r#"{"available":false,"reasonId":"not-configured","reason":"The operator has not configured a file-sharing endpoint.","scope":"off","cleartext":false,"url":"","eligible":true}"#
        )
    );
    let (s, _, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"off"}"#,
        T0 + 1,
    );
    assert_eq!(s, 503);
    w.node.execute_batch(DAV_SETTINGS).unwrap();
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"lan"}"#,
        T0 + 2,
    );
    assert_eq!(
        (s, v["error"].as_str()),
        (
            400,
            Some("This sharing scope is not configured by the operator.")
        )
    );
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"off"}"#,
        T0 + 3,
    );
    assert_eq!((s, v["available"].as_bool()), (200, Some(false)));
    // Signed out: the gate's 401.
    let mut stranger = Browser::new("10.0.0.2");
    let (s, _, _) = call(&w, &mut stranger, "GET", "/api/profile/sharing", "", T0 + 4);
    assert_eq!(s, 401);
}

#[test]
fn sharing_with_an_invalid_environment_is_an_internal_error() {
    let mut dav = lan_cleartext();
    dav.scope = Some("everywhere".into());
    let w = world_with(false, dav);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let (s, _, r) = call(&w, &mut owner, "GET", "/api/profile/sharing", "", T0);
    assert_eq!((s, r.body.as_str()), (500, r#"{"error":"Internal error"}"#));
    // An invalid scope is the caller's 400 even when the environment is broken.
    let (s, v, _) = call(
        &w,
        &mut owner,
        "PUT",
        "/api/profile/sharing",
        r#"{"scope":"nope"}"#,
        T0 + 1,
    );
    assert_eq!(
        (s, v["error"].as_str()),
        (400, Some("Choose a sharing scope."))
    );
}

/// A device (bearer) token never reaches account-security routes: Settings -> Sharing is
/// browser-only, so both verbs get the shared 403 and nothing is written (core#243 drops Node's
/// copy of this test).
#[test]
fn a_device_token_is_refused_on_sharing_and_writes_nothing() {
    let w = world_with(true, lan_cleartext());
    w.node.execute_batch(DAV_SETTINGS).unwrap();
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let mut app = Browser::new("10.0.0.20");
    let (_, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/code",
        r#"{"client_name":"Synthetic Mac"}"#,
        T0,
    );
    let device_code = v["device_code"].as_str().unwrap().to_string();
    let user_code = v["user_code"].as_str().unwrap().to_string();
    let (s, _, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/auth/device/approve",
        &format!(r#"{{"user_code":"{user_code}","approve":true}}"#),
        T0 + 4,
    );
    assert_eq!(s, 200);
    let poll = format!(
        r#"{{"grant_type":"urn:ietf:params:oauth:grant-type:device_code","device_code":"{device_code}"}}"#
    );
    let (s, v, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &poll,
        T0 + 20_000,
    );
    assert_eq!(s, 200);
    let token = v["access_token"].as_str().unwrap().to_string();
    let audit = "SELECT count(*) FROM audit_events";
    let audits_before = count(&w, audit);
    for (method, body) in [("GET", ""), ("PUT", r#"{"scope":"off"}"#)] {
        let req = Request {
            method: method.into(),
            path: "/api/profile/sharing".into(),
            creds: Creds {
                cookie: None,
                authorization: Some(format!("Bearer {token}")),
                origin: None,
                csrf: None,
                sec_fetch_site: None,
                method: method.into(),
                sec_fetch_mode: None,
                sec_fetch_dest: None,
                x_forwarded_proto: None,
            },
            user_agent: "synthetic-test".into(),
            content_type: "application/json".into(),
            client_ip: "10.0.0.20".into(),
            body: Body {
                bytes: body.as_bytes().to_vec(),
                over: false,
            },
        };
        let Outcome::Reply(r) = w.acct.handle(&req, T0 + 30_000) else {
            panic!("{method} passed to Node");
        };
        assert_eq!(
            (r.status, r.body.as_str()),
            (
                403,
                r#"{"error":"This needs a signed-in browser session.","code":"browser_session_required"}"#
            ),
            "{method}"
        );
    }
    assert_eq!(count(&w, "SELECT count(*) FROM dav_settings"), 0);
    assert_eq!(count(&w, audit), audits_before);
}

#[test]
fn framing_preferences_real_device_token_reads_writes_and_respects_disablement() {
    let w = world(true);
    let mut owner = Browser::new("10.0.0.1");
    let id = setup(&w, &mut owner);
    // Portable tests initialize the workspace; real Linux first-use/legacy behavior
    // is a separate mandatory native test.
    std::fs::create_dir_all(w.dir.path().join("users").join(&id)).unwrap();
    let mut app = Browser::new("10.0.0.20");
    let (_, code, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/code",
        r#"{"client_name":"Synthetic client"}"#,
        T0,
    );
    let device = code["device_code"].as_str().unwrap();
    let user = code["user_code"].as_str().unwrap();
    assert_eq!(
        call(
            &w,
            &mut owner,
            "POST",
            "/api/auth/device/approve",
            &format!(r#"{{"user_code":"{user}","approve":true}}"#),
            T0 + 4
        )
        .0,
        200
    );
    let (status, token, _) = call(
        &w,
        &mut app,
        "POST",
        "/api/auth/device/token",
        &format!(
            r#"{{"grant_type":"urn:ietf:params:oauth:grant-type:device_code","device_code":"{device}"}}"#
        ),
        T0 + 20_000,
    );
    assert_eq!(status, 200);
    let token = token["access_token"].as_str().unwrap();
    let request = |method: &str, body: &str| Request {
        method: method.into(),
        path: "/api/chat-framing/preferences".into(),
        creds: Creds {
            cookie: None,
            authorization: Some(format!("Bearer {token}")),
            origin: None,
            csrf: None,
            sec_fetch_site: None,
            method: method.into(),
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
        },
        user_agent: "Synthetic client".into(),
        content_type: "application/json".into(),
        client_ip: "10.0.0.20".into(),
        body: Body {
            bytes: body.as_bytes().to_vec(),
            over: false,
        },
    };
    for (method, body) in [("GET", ""), ("PUT", r#"{"autoAccept":true}"#)] {
        let Outcome::Reply(r) = w.acct.handle(&request(method, body), T0 + 20_001) else {
            panic!("native route fell through")
        };
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let before = std::fs::read(
        w.dir
            .path()
            .join("users")
            .join(&id)
            .join("chat-framing.json"),
    )
    .unwrap();
    w.node
        .execute(
            "UPDATE users SET disabled_at=?1 WHERE id=?2",
            (T0 + 20_002, &id),
        )
        .unwrap();
    let Outcome::Reply(r) = w
        .acct
        .handle(&request("PUT", r#"{"autoAccept":false}"#), T0 + 20_003)
    else {
        panic!("native route fell through")
    };
    assert_eq!(r.status, 401);
    assert_eq!(
        std::fs::read(
            w.dir
                .path()
                .join("users")
                .join(&id)
                .join("chat-framing.json")
        )
        .unwrap(),
        before
    );
}

/// Every row of every table, by table (sbstndalton/noevia#2582: what the operator command may change).
fn dump(w: &World) -> std::collections::BTreeMap<String, Vec<String>> {
    let tables: Vec<String> = w
        .node
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables
        .into_iter()
        .map(|t| {
            let cols: Vec<String> = w
                .node
                .prepare(&format!("SELECT name FROM pragma_table_info('{t}')"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let expr = cols
                .iter()
                .map(|c| format!("quote(\"{c}\")"))
                .collect::<Vec<_>>()
                .join("||','||");
            let rows: Vec<String> = w
                .node
                .prepare(&format!("SELECT {expr} FROM \"{t}\" ORDER BY rowid"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            (t, rows)
        })
        .collect()
}

/// The operator command's writer: its own connection, as a second process next to the server has.
fn operator_writer(w: &World) -> Writer {
    Writer::open(w.dir.path(), RustAuth::owned()).unwrap()
}

#[test]
fn an_operator_invitation_is_accepted_by_the_normal_flow_for_each_role() {
    use server_account::operator::{self, Role};
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    let owner_id = setup(&w, &mut owner);
    let ops = operator_writer(&w);
    for (i, role) in [Role::Member, Role::Admin].into_iter().enumerate() {
        let now = T0 + 10 * i as i64;
        let made = operator::create(&ops, role, now).unwrap();
        assert_eq!(made.expires_at, now + 86_400_000);
        assert!(!format!("{made:?}").contains(&made.token));
        let (created_by, stored): (String, String) = w
            .node
            .query_row(
                "SELECT created_by, role FROM invitations WHERE token_hash=?1",
                [server_auth::js::digest(&made.token)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (created_by.as_str(), stored.as_str()),
            (owner_id.as_str(), role.as_str())
        );
        // The audit event names the command, not an account.
        let (actor, detail): (Option<String>, String) = w
            .node
            .query_row(
                "SELECT actor_user_id, detail FROM audit_events WHERE action='invite.create' ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(actor, None);
        assert_eq!(
            detail,
            format!(
                r#"{{"role":"{}","via":"operator-invitation"}}"#,
                role.as_str()
            )
        );
        // No account, session or password until the invitation is accepted.
        assert_eq!(count(&w, "SELECT count(*) FROM users"), 1 + i as i64);
        let mut guest = Browser::new("10.0.1.1");
        let body = format!(
            r#"{{"token":"{}","username":"QA-Op-{}","password":"{PASSWORD}"}}"#,
            made.token,
            role.as_str()
        );
        let (s, v, _) = call(
            &w,
            &mut guest,
            "POST",
            "/api/auth/invitations/accept",
            &body,
            now + 1,
        );
        assert_eq!(s, 201);
        assert_eq!(v["user"]["role"], role.as_str());
        // Single use.
        let (s, _, _) = call(
            &w,
            &mut Browser::new("10.0.1.2"),
            "POST",
            "/api/auth/invitations/accept",
            &body.replace("QA-Op-", "QA-Again-"),
            now + 2,
        );
        assert_eq!(s, 400);
    }
    // Expired after 24 hours.
    let made = operator::create(&ops, Role::Member, T0).unwrap();
    let body = format!(
        r#"{{"token":"{}","username":"QA-Late","password":"{PASSWORD}"}}"#,
        made.token
    );
    let (s, _, _) = call(
        &w,
        &mut Browser::new("10.0.1.3"),
        "POST",
        "/api/auth/invitations/accept",
        &body,
        T0 + 86_400_000,
    );
    assert_eq!(s, 400);
}

#[test]
fn an_operator_invitation_changes_only_its_invitation_and_audit_rows() {
    use server_account::operator::{self, Role};
    let w = world(false);
    let mut owner = Browser::new("10.0.0.1");
    setup(&w, &mut owner);
    let (s, _, _) = call(
        &w,
        &mut owner,
        "POST",
        "/api/admin/invitations",
        r#"{"role":"member"}"#,
        T0,
    );
    assert_eq!(s, 201);
    let before = dump(&w);
    operator::create(&operator_writer(&w), Role::Admin, T0 + 5).unwrap();
    let after = dump(&w);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    for (table, rows) in &before {
        let now = &after[table];
        match table.as_str() {
            "invitations" | "audit_events" => {
                assert_eq!(now.len(), rows.len() + 1, "{table}");
                assert_eq!(&now[..rows.len()], &rows[..], "{table}");
            }
            // AUTOINCREMENT's counter for audit_events moves with the new row; no other does.
            "sqlite_sequence" => {
                let others = |v: &Vec<String>| {
                    v.iter()
                        .filter(|r| !r.starts_with("'audit_events',"))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                assert_eq!(others(now), others(rows));
            }
            _ => assert_eq!(now, rows, "{table}"),
        }
    }
}

#[test]
fn the_operator_invitation_refuses_an_empty_store_and_a_store_without_an_active_administrator() {
    use server_account::operator::{self, Refusal, Role};
    let w = world(false);
    let ops = operator_writer(&w);
    assert!(matches!(
        operator::create(&ops, Role::Admin, T0),
        Err(Refusal::EmptyStore)
    ));
    assert_eq!(count(&w, "SELECT count(*) FROM invitations"), 0);
    assert_eq!(count(&w, "SELECT count(*) FROM audit_events"), 0);
    let mut owner = Browser::new("10.0.0.1");
    let owner_id = setup(&w, &mut owner);
    w.node
        .execute(
            "UPDATE users SET disabled_at=?1 WHERE id=?2",
            (T0, &owner_id),
        )
        .unwrap();
    let audits = count(&w, "SELECT count(*) FROM audit_events");
    assert!(matches!(
        operator::create(&ops, Role::Member, T0 + 1),
        Err(Refusal::NoActiveAdministrator)
    ));
    assert_eq!(count(&w, "SELECT count(*) FROM invitations"), 0);
    assert_eq!(count(&w, "SELECT count(*) FROM audit_events"), audits);
    assert_eq!(Role::parse("owner"), None);
    assert_eq!(Role::parse("Admin"), None);
    assert_eq!(Role::parse(""), None);
}

// "Sign out all other devices": DELETE /api/auth/sessions/others.
const OTHERS: &str = "/api/auth/sessions/others";

#[test]
fn signing_out_the_other_devices_ends_only_this_accounts_other_sessions() {
    let w = world(false);
    let mut here = Browser::new("198.51.100.7");
    let id = setup(&w, &mut here);
    let mut phone = password_sign_in(&w, "198.51.100.8", T0 + 1_000);
    let mut laptop = password_sign_in(&w, "198.51.100.9", T0 + 2_000);
    add_user(&w, "other-d13");
    add_session(&w, "other-live-d13", "other-d13", T0, T0, T0 + 20 * DAY_MS);
    let at = T0 + 3_000;
    for b in [&mut here, &mut phone, &mut laptop] {
        assert_eq!(call(&w, b, "GET", "/api/auth/session", "", at).0, 200);
    }

    // An app password is not a browser session: it stays.
    let made = call(
        &w,
        &mut here,
        "POST",
        "/api/profile/app-passwords",
        r#"{"name":"Synthetic files app","scope":"lan"}"#,
        at,
    );
    assert_eq!(made.0, 201, "{}", made.2.body);

    let (s, v, r) = call(&w, &mut here, "DELETE", OTHERS, "", at + 1);
    assert_eq!((s, v["ended"].as_i64()), (200, Some(2)), "{}", r.body);
    assert!(r.cookies.is_empty(), "this device keeps its cookies");

    // The two ended ones are refused at their next request, reading or writing.
    for b in [&mut phone, &mut laptop] {
        assert_eq!(
            call(&w, &mut b.clone(), "GET", "/api/auth/session", "", at + 2).0,
            401
        );
        let write = r#"{"displayName":"x"}"#;
        assert_eq!(call(&w, b, "PATCH", "/api/profile", write, at + 2).0, 401);
    }
    // This one goes on, and is the only one listed.
    let (s, v, _) = call(&w, &mut here, "GET", "/api/profile", "", at + 3);
    assert_eq!((s, v["sessions"].as_array().map(Vec::len)), (200, Some(1)));
    assert_eq!(v["sessions"][0]["current"], true);
    assert!(session_exists(&w, "other-live-d13"), "another person's");
    assert_eq!(count(&w, "SELECT count(*) FROM app_passwords"), 1);
    let audited = format!(
        "SELECT count(*) FROM audit_events WHERE action='session.revoke-others' AND actor_user_id='{id}' AND detail='{{\"count\":2}}'"
    );
    assert_eq!(count(&w, &audited), 1);

    // Nothing left to end is fine, and writes no second record.
    let (s, v, _) = call(&w, &mut here, "DELETE", OTHERS, "", at + 4);
    assert_eq!((s, v["ended"].as_i64()), (200, Some(0)));
    assert_eq!(count(&w, &audited), 1);
}

#[test]
fn signing_out_the_other_devices_has_the_same_gate_as_ending_one() {
    let w = world(false);
    let mut here = Browser::new("198.51.100.7");
    let id = setup(&w, &mut here);
    add_session(&w, "phone-d13", &id, T0, T0, T0 + 20 * DAY_MS);
    for path in [OTHERS, "/api/auth/sessions/phone-d13"] {
        let refused = |b: Browser, why: &str| {
            let (s, _, r) = call(&w, &mut b.clone(), "DELETE", path, "", T0 + 1);
            assert_eq!(s, 403, "{why}: {}", r.body);
            assert!(session_exists(&w, "phone-d13"), "{why}: nothing was ended");
        };
        refused(
            Browser {
                csrf: None,
                ..here.clone()
            },
            "no CSRF token",
        );
        refused(
            Browser {
                csrf: Some("synthetic-wrong".into()),
                ..here.clone()
            },
            "a wrong CSRF token",
        );
        refused(
            Browser {
                no_origin: true,
                ..here.clone()
            },
            "no word on where it came from",
        );
        refused(
            Browser {
                no_origin: true,
                fetch_site: Some("cross-site".into()),
                ..here.clone()
            },
            "another site",
        );
        let mut nobody = Browser::new("198.51.100.10");
        assert_eq!(call(&w, &mut nobody, "DELETE", path, "", T0 + 1).0, 401);
        assert!(session_exists(&w, "phone-d13"));
    }
    // Reading the address ends nothing (the route is DELETE only).
    let get = Request {
        method: "GET".into(),
        path: OTHERS.into(),
        creds: Creds {
            cookie: here.session.as_ref().map(|s| format!("cowork_session={s}")),
            authorization: None,
            origin: None,
            csrf: None,
            sec_fetch_site: None,
            method: "GET".into(),
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
        },
        user_agent: "synthetic-test".into(),
        content_type: String::new(),
        client_ip: "198.51.100.7".into(),
        body: Body::default(),
    };
    assert_eq!(w.acct.handle(&get, T0 + 2), Outcome::Pass);
    assert!(session_exists(&w, "phone-d13"));
}

/// All or none: when the record of it cannot be written, no session is ended.
#[test]
fn signing_out_the_other_devices_is_one_transaction() {
    let w = world(false);
    let mut here = Browser::new("198.51.100.7");
    let id = setup(&w, &mut here);
    for hash in ["a-d13", "b-d13"] {
        add_session(&w, hash, &id, T0, T0, T0 + 20 * DAY_MS);
    }
    w.node
        .execute_batch("CREATE TRIGGER d13 BEFORE INSERT ON audit_events WHEN NEW.action='session.revoke-others' BEGIN SELECT RAISE(ABORT,'synthetic'); END;")
        .unwrap();
    assert_eq!(call(&w, &mut here, "DELETE", OTHERS, "", T0 + 1).0, 500);
    assert!(session_exists(&w, "a-d13") && session_exists(&w, "b-d13"));
    w.node.execute_batch("DROP TRIGGER d13;").unwrap();
    assert_eq!(call(&w, &mut here, "DELETE", OTHERS, "", T0 + 2).0, 200);
    assert!(!session_exists(&w, "a-d13") && !session_exists(&w, "b-d13"));
}

/// Two devices press the button at the same moment: one wins and stays, the other is signed out.
/// They never end each other.
#[test]
fn two_devices_signing_out_the_others_at_once_leave_one_signed_in() {
    let w = world(false);
    let id = setup(&w, &mut Browser::new("198.51.100.7"));
    let mine = format!("SELECT count(*) FROM sessions WHERE user_id='{id}'");
    let request = |i: usize| Request {
        method: "DELETE".into(),
        path: OTHERS.into(),
        creds: Creds {
            cookie: Some(format!("cowork_session=race-{i}; cowork_csrf=csrf-{i}")),
            authorization: None,
            origin: Some(ORIGIN.into()),
            csrf: Some(format!("csrf-{i}")),
            sec_fetch_site: None,
            method: "DELETE".into(),
            sec_fetch_mode: None,
            sec_fetch_dest: None,
            x_forwarded_proto: None,
        },
        user_agent: "synthetic-test".into(),
        content_type: String::new(),
        client_ip: "198.51.100.7".into(),
        body: Body::default(),
    };
    for round in 0..60 {
        w.node.execute("DELETE FROM sessions", []).unwrap();
        for i in 0..2 {
            w.node
                .execute(
                    "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,?3,?4,?4,?5,'Synthetic Browser','127.0.0.1')",
                    (
                        server_auth::js::digest(&format!("race-{i}")),
                        &id,
                        server_auth::js::digest(&format!("csrf-{i}")),
                        T0,
                        T0 + DAY_MS,
                    ),
                )
                .unwrap();
        }
        let start = std::sync::Barrier::new(2);
        let mut statuses: Vec<u16> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2)
                .map(|i| {
                    let (acct, start, req) = (&w.acct, &start, request(i));
                    s.spawn(move || {
                        start.wait();
                        match acct.handle(&req, T0 + 1) {
                            Outcome::Reply(r) => r.status,
                            Outcome::Pass => 0,
                        }
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 401], "round {round}");
        assert_eq!(count(&w, &mine), 1, "round {round}");
    }
}
