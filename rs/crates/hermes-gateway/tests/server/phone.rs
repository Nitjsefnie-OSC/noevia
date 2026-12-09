//! App keys, the phone listener and approvals, against the same real listener, sign-in gate and
//! stand-in instances.

use super::*;
use hermes_gateway::serve::serve_phone;

const PEPPER: &str = "synthetic-app-key-pepper-0123456789abc";

struct Phone {
    rig: Rig,
    /// The web listener of the gateway that has the phone listener on.
    web: SocketAddr,
    app: SocketAddr,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn db(rig: &Rig) -> Connection {
    Connection::open(server_store::db_path(&rig.dir.path().join("data"))).unwrap()
}

fn keys_db(rig: &Rig) -> Connection {
    Connection::open(rig.dir.path().join("state").join("app-keys.db")).unwrap()
}

fn phone_env(rig: &mut Rig) {
    let pepper = rig.dir.path().join("pepper.key");
    write_private(&pepper, &format!("{PEPPER}\n"), 0o600);
    for (k, v) in [
        ("NOEVIA_HERMES_APP_LISTENER", "1"),
        ("NOEVIA_HERMES_APP_BIND", "127.0.0.1:2"),
        ("NOEVIA_HERMES_AGENT_ADDRS", "127.0.0.2"),
        (
            "NOEVIA_HERMES_APP_KEY_PEPPER_FILE",
            pepper.to_str().unwrap(),
        ),
    ] {
        rig.env.insert(k.into(), v.into());
    }
}

/// Both listeners over one service, as the binary runs them.
async fn start_both(env: &HashMap<String, String>) -> (SocketAddr, SocketAddr) {
    let settings = Settings::from_lookup(|k| env.get(k).cloned()).unwrap();
    let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = (web.local_addr().unwrap(), app.local_addr().unwrap());
    let service = Service::new(settings.live, Limits::default());
    tokio::spawn(serve_phone(app, Arc::clone(&service)));
    tokio::spawn(serve(web, service));
    at
}

/// Signs A and B in "just now", as making a key requires.
fn sign_in_now(rig: &Rig) {
    db(rig)
        .execute("UPDATE sessions SET created_at=?1", [now()])
        .unwrap();
}

async fn phone() -> Phone {
    let mut rig = rig().await;
    phone_env(&mut rig);
    sign_in_now(&rig);
    let (web, app) = start_both(&rig.env).await;
    Phone { rig, web, app }
}

/// Makes a key for `user`: (id, key).
async fn make_key(web: SocketAddr, user: &str) -> (String, String) {
    let (status, body) = browser(
        web,
        user,
        "POST",
        "/hermes/app-keys",
        &[],
        r#"{"label":"qa phone"}"#,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    (
        v["id"].as_str().unwrap().to_string(),
        v["key"].as_str().unwrap().to_string(),
    )
}

async fn app(at: SocketAddr, key: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let bearer = format!("Bearer {key}");
    let res = send(
        at,
        method,
        path,
        &[
            ("authorization", bearer.as_str()),
            ("content-type", "application/json"),
        ],
        body,
    )
    .await;
    let status = res.status().as_u16();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn answer_body(request_id: &str, generation: i64, choice: &str) -> String {
    format!(
        r#"{{"request_id":"{request_id}","execution_generation":{generation},"choice":"{choice}"}}"#
    )
}

fn approvals_sent(fake: &Fake) -> Vec<String> {
    fake.seen()
        .into_iter()
        .filter(|s| s.path.ends_with("/approval"))
        .map(|s| s.body)
        .collect()
}

#[tokio::test]
async fn the_phone_listener_and_app_keys_are_off_by_default() {
    let mut rig = rig().await;
    sign_in_now(&rig);
    let off = Settings::from_lookup(|k| rig.env.get(k).cloned()).unwrap();
    assert!(off.live.unwrap().phone.is_none());
    for (method, path) in [
        ("GET", "/hermes/app-keys"),
        ("POST", "/hermes/app-keys"),
        ("DELETE", "/hermes/app-keys/abcdef01"),
    ] {
        let (status, _) = browser(rig.at, A, method, path, &[], r#"{"label":"x"}"#).await;
        assert_eq!(status, 404, "{method}");
    }
    // Only exactly "1" turns it on, whatever else is set.
    phone_env(&mut rig);
    for value in ["", "0", "true", "yes", " 1"] {
        rig.env
            .insert("NOEVIA_HERMES_APP_LISTENER".into(), value.into());
        let s = Settings::from_lookup(|k| rig.env.get(k).cloned()).unwrap();
        assert!(s.live.unwrap().phone.is_none(), "{value:?}");
    }
    assert!(!rig.dir.path().join("state").join("app-keys.db").exists());
    // A phone socket on a gateway without the feature answers nothing but 404.
    let settings = Settings::from_lookup(|k| rig.env.get(k).cloned()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(serve_phone(
        listener,
        Service::new(settings.live, Limits::default()),
    ));
    assert_eq!(status(send(at, "GET", "/health", &[], "").await).await, 404);
}

#[tokio::test]
async fn bad_phone_settings_stop_the_start() {
    let mut rig = rig().await;
    phone_env(&mut rig);
    let start =
        |env: &HashMap<String, String>| Settings::from_lookup(|k| env.get(k).cloned()).map(|_| ());
    assert_eq!(start(&rig.env), Ok(()));
    let loose = rig.dir.path().join("loose.key");
    write_private(&loose, PEPPER, 0o640);
    let short = rig.dir.path().join("short.key");
    write_private(&short, "short", 0o600);
    let scope = rig.env["NOEVIA_HERMES_SCOPE_SECRET_FILE"].clone();
    for (name, value) in [
        ("NOEVIA_HERMES_APP_BIND", "0.0.0.0:8643"),
        ("NOEVIA_HERMES_APP_BIND", "192.168.1.10:8643"),
        ("NOEVIA_HERMES_APP_BIND", "100.101.102.103:8643"),
        ("NOEVIA_HERMES_APP_BIND", "127.0.0.1:0"),
        ("NOEVIA_HERMES_APP_BIND", "127.0.0.1:1"),
        ("NOEVIA_HERMES_APP_BIND", "phone.example:8643"),
        ("NOEVIA_HERMES_APP_BIND", ""),
        ("NOEVIA_HERMES_TAILSCALE_ADDR", "192.168.1.10"),
        ("NOEVIA_HERMES_TAILSCALE_ADDR", "tailnet"),
        ("NOEVIA_HERMES_AGENT_ADDRS", ""),
        ("NOEVIA_HERMES_AGENT_ADDRS", "127.0.0.1"),
        ("NOEVIA_HERMES_AGENT_ADDRS", "modelhost"),
        ("NOEVIA_HERMES_APP_KEY_PEPPER_FILE", ""),
        ("NOEVIA_HERMES_APP_KEY_PEPPER_FILE", "/nonexistent"),
        ("NOEVIA_HERMES_APP_KEY_PEPPER_FILE", loose.to_str().unwrap()),
        ("NOEVIA_HERMES_APP_KEY_PEPPER_FILE", short.to_str().unwrap()),
        ("NOEVIA_HERMES_APP_KEY_PEPPER_FILE", scope.as_str()),
    ] {
        let mut env = rig.env.clone();
        env.insert(name.into(), value.into());
        assert!(start(&env).is_err(), "{name}={value}");
    }
}

#[tokio::test]
async fn only_a_freshly_signed_in_browser_makes_keys_and_the_key_is_shown_once() {
    let p = phone().await;
    let label = r#"{"label":"qa phone"}"#;
    // Not signed in, a device token, a write without CSRF.
    assert_eq!(
        status(send(p.web, "POST", "/hermes/app-keys", &[], label).await).await,
        401
    );
    let device = [("authorization", "Bearer nva_synthetic_device_token")];
    for method in ["GET", "POST"] {
        let res = send(p.web, method, "/hermes/app-keys", &device, label).await;
        assert_eq!(res.status().as_u16(), 403, "device {method}");
    }
    let cookie = format!("cowork_session=s-{A}; cowork_csrf=c-{A}");
    let res = send(
        p.web,
        "POST",
        "/hermes/app-keys",
        &[("cookie", cookie.as_str()), ("origin", ORIGIN)],
        label,
    )
    .await;
    assert_eq!(res.status().as_u16(), 403, "no CSRF token");
    let long = format!(r#"{{"label":"{}"}}"#, "x".repeat(65));
    for bad in [
        "{}",
        "[]",
        r#"{"label":""}"#,
        r#"{"label":"  "}"#,
        r#"{"label":5}"#,
        r#"{"label":"a\nb"}"#,
        r#"{"label":"x","expires_at":9}"#,
        long.as_str(),
    ] {
        let (status, _) = browser(p.web, A, "POST", "/hermes/app-keys", &[], bad).await;
        assert_eq!(status, 400, "{bad}");
    }

    let (id, key) = make_key(p.web, A).await;
    assert!(key.starts_with("nvh_") && key.len() == 68);
    let (status, list) = browser(p.web, A, "GET", "/hermes/app-keys", &[], "").await;
    assert_eq!(status, 200);
    assert!(list.contains(&id) && !list.contains(&key) && !list.contains("hash"));
    // Nothing the gateway keeps holds the key.
    let secret_half = &key.as_bytes()[12..];
    for entry in fs::read_dir(p.rig.dir.path().join("state")).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        assert!(!bytes.windows(secret_half.len()).any(|w| w == secret_half));
    }
    // An app key cannot manage keys, on either listener.
    assert_eq!(
        app(p.web, &key, "POST", "/hermes/app-keys", label).await.0,
        401
    );
    assert_eq!(app(p.app, &key, "POST", "/app-keys", label).await.0, 404);
    assert_eq!(app(p.app, &key, "GET", "/hermes/app-keys", "").await.0, 404);
    // Another account sees and revokes nothing of A's.
    let (_, list_b) = browser(p.web, B, "GET", "/hermes/app-keys", &[], "").await;
    assert!(!list_b.contains(&id));
    let one = format!("/hermes/app-keys/{id}");
    assert_eq!(browser(p.web, B, "DELETE", &one, &[], "").await.0, 404);
    assert_eq!(app(p.app, &key, "GET", "/v1/models", "").await.0, 200);

    // Five at most.
    for _ in 0..4 {
        make_key(p.web, A).await;
    }
    let (status, body) = browser(p.web, A, "POST", "/hermes/app-keys", &[], label).await;
    assert_eq!(status, 409, "{body}");
    // A session that signed in a while ago may list and revoke, not make.
    db(&p.rig)
        .execute("UPDATE sessions SET created_at=?1", [now() - 6 * 60 * 1000])
        .unwrap();
    let (status, body) = browser(p.web, A, "POST", "/hermes/app-keys", &[], label).await;
    assert_eq!(
        (status, body.contains("sign_in_again")),
        (403, true),
        "{body}"
    );
    assert_eq!(browser(p.web, A, "DELETE", &one, &[], "").await.0, 200);
    assert_eq!(app(p.app, &key, "GET", "/v1/models", "").await.0, 401);
}

#[tokio::test]
async fn the_phone_listener_takes_an_app_key_and_nothing_else() {
    let p = phone().await;
    let (_, key) = make_key(p.web, A).await;
    let (status, _) = app(p.app, &key, "POST", "/api/sessions", "{}").await;
    assert_eq!(status, 201);
    let seen = p.rig.a.seen();
    let last = seen.last().unwrap();
    assert_eq!(
        last.header("authorization"),
        [format!("Bearer {}", p.rig.a.key)]
    );
    assert!(last.header("x-hermes-session-key")[0].starts_with("nv1."));
    assert!(
        p.rig.b.seen().is_empty(),
        "A's key reaches only A's instance"
    );
    let before = p.rig.a.seen().len();

    let cookie = format!("cowork_session=s-{A}; cowork_csrf=c-{A}");
    let instance_key = format!("Bearer {}", p.rig.a.key);
    let legacy = format!("Bearer {LEGACY}");
    let bearer = format!("Bearer {key}");
    // Same public id, another secret.
    let mut forged = key.clone();
    let last_char = if forged.pop() == Some('0') { '1' } else { '0' };
    forged.push(last_char);
    let forged = format!("Bearer {forged}");
    for (method, path) in EVERY_ROUTE {
        let path = path.strip_prefix("/hermes").unwrap();
        for headers in [
            vec![],
            vec![("cookie", cookie.as_str()), ("origin", ORIGIN)],
            vec![("authorization", "Bearer nva_synthetic_device_token")],
            vec![("authorization", legacy.as_str())],
            // What the agent's own container holds.
            vec![("authorization", instance_key.as_str())],
            vec![("authorization", forged.as_str())],
            vec![
                ("authorization", bearer.as_str()),
                ("authorization", bearer.as_str()),
            ],
        ] {
            let res = send(p.app, method, path, &headers, "{}").await;
            assert_eq!(res.status().as_u16(), 401, "{method} {path} {headers:?}");
        }
    }
    // Unprefixed only; the web surface does not take the key.
    for path in ["/hermes/v1/models", "/p/default/v1/models", "/api/jobs"] {
        assert_eq!(app(p.app, &key, "GET", path, "").await.0, 404, "{path}");
    }
    assert_eq!(
        app(p.web, &key, "GET", "/hermes/v1/models", "").await.0,
        401
    );
    assert_eq!(p.rig.a.seen().len(), before);
}

#[tokio::test]
async fn revoked_expired_and_outdated_keys_and_disabled_accounts_stop_at_once() {
    let p = phone().await;
    let models = "/v1/models";
    let (id, revoked) = make_key(p.web, A).await;
    let (expired_id, expired) = make_key(p.web, A).await;
    let (_, old_password) = make_key(p.web, A).await;
    let (_, other) = make_key(p.web, B).await;
    for key in [&revoked, &expired, &old_password, &other] {
        assert_eq!(app(p.app, key, "GET", models, "").await.0, 200);
    }
    let one = format!("/hermes/app-keys/{id}");
    assert_eq!(browser(p.web, A, "DELETE", &one, &[], "").await.0, 200);
    assert_eq!(app(p.app, &revoked, "GET", models, "").await.0, 401);
    keys_db(&p.rig)
        .execute(
            "UPDATE hermes_app_keys SET expires_at=?1 WHERE key_id=?2",
            (now() - 1, &expired_id),
        )
        .unwrap();
    assert_eq!(app(p.app, &expired, "GET", models, "").await.0, 401);
    // A password change or reset bumps the epoch.
    assert_eq!(app(p.app, &old_password, "GET", models, "").await.0, 200);
    db(&p.rig)
        .execute("UPDATE users SET credential_epoch=1 WHERE id=?1", [A])
        .unwrap();
    assert_eq!(app(p.app, &old_password, "GET", models, "").await.0, 401);
    assert_eq!(app(p.app, &other, "GET", models, "").await.0, 200);
    db(&p.rig)
        .execute("UPDATE users SET disabled_at=1 WHERE id=?1", [B])
        .unwrap();
    assert_eq!(app(p.app, &other, "GET", models, "").await.0, 401);
}

#[tokio::test]
async fn the_hermes_host_is_refused_on_both_listeners() {
    let p = phone().await;
    let (_, key) = make_key(p.web, A).await;
    let bearer = format!("Bearer {key}");
    let cookie = format!("cowork_session=s-{A}; cowork_csrf=c-{A}");
    for (at, path, header) in [
        (p.app, "/v1/runs/run_a/approval", ("authorization", &bearer)),
        (p.web, "/hermes/v1/runs/run_a/approval", ("cookie", &cookie)),
        (p.app, "/health", ("authorization", &bearer)),
    ] {
        // 127.0.0.2 stands for the agent's host.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.2:0".parse().unwrap()).unwrap();
        let stream = socket.connect(at).await.unwrap();
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        tokio::spawn(conn);
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "qa.noevia.test")
            .header(header.0, header.1.as_str())
            .body(Full::new(Bytes::from(answer_body("q", 1, "once"))))
            .unwrap();
        let res = sender.send_request(req).await.unwrap();
        assert_eq!(res.status().as_u16(), 403, "{path}");
    }
    assert!(p.rig.a.seen().is_empty());
}

#[tokio::test]
async fn an_approval_is_answered_once_by_its_owner_after_it_was_shown() {
    let p = phone().await;
    let (_, key) = make_key(p.web, A).await;
    let (_, key_b) = make_key(p.web, B).await;
    let approve = "/v1/runs/run_a/approval";
    let on_web = "/hermes/v1/runs/run_a/approval";
    assert_eq!(
        app(p.app, &key, "POST", "/v1/runs", r#"{"input":"x"}"#)
            .await
            .0,
        202
    );
    let once = answer_body("ev_a", 1, "once");
    // Not yet shown.
    let (status, body) = app(p.app, &key, "POST", approve, &once).await;
    assert_eq!(
        (status, body.contains("approval_not_seen")),
        (409, true),
        "{body}"
    );
    // The prompt reaches the approver exactly as the instance wrote it.
    let (status, events) = app(p.app, &key, "GET", "/v1/runs/run_a/events", "").await;
    assert_eq!(status, 200);
    assert!(
        events.contains(r#""command":"<write to AGENTS.md>""#),
        "{events}"
    );

    // Another account, by either way in.
    assert_eq!(app(p.app, &key_b, "POST", approve, &once).await.0, 404);
    assert_eq!(browser(p.web, B, "POST", on_web, &[], &once).await.0, 404);
    // Standing grants and loose answers.
    for body in [
        answer_body("ev_a", 1, "always"),
        answer_body("ev_a", 1, "session"),
        r#"{"choice":"once"}"#.to_string(),
        r#"{"request_id":"ev_a","execution_generation":1,"choice":"once","all":true}"#.to_string(),
    ] {
        assert_eq!(
            app(p.app, &key, "POST", approve, &body).await.0,
            400,
            "{body}"
        );
    }
    let always = answer_body("ev_a", 1, "always");
    let (status, _) = browser(p.web, A, "POST", on_web, &[], &always).await;
    assert_eq!(status, 400, "no always from a browser either");
    // Wrong execution, a prompt past its time, a prompt that never was.
    for (body, code, want) in [
        (answer_body("ev_a", 2, "once"), "approval_stale", 409),
        (answer_body("late_a", 1, "once"), "approval_expired", 410),
        (answer_body("other", 1, "once"), "approval_not_seen", 409),
    ] {
        let (status, got) = app(p.app, &key, "POST", approve, &body).await;
        assert_eq!((status, got.contains(code)), (want, true), "{got}");
    }
    // A session grant the instance did not offer.
    let session = answer_body("ev_a", 1, "session");
    let (status, got) = browser(p.web, A, "POST", on_web, &[], &session).await;
    assert_eq!(
        (status, got.contains("approval_choice_not_offered")),
        (409, true),
        "{got}"
    );
    assert!(approvals_sent(&p.rig.a).is_empty());

    assert_eq!(app(p.app, &key, "POST", approve, &once).await.0, 200);
    // Replayed, changed, or from the owner's browser: used up. Reading the events again does not
    // reopen it.
    app(p.app, &key, "GET", "/v1/runs/run_a/events", "").await;
    for choice in ["once", "deny"] {
        let body = answer_body("ev_a", 1, choice);
        let (status, got) = app(p.app, &key, "POST", approve, &body).await;
        assert_eq!(
            (status, got.contains("approval_already_answered")),
            (409, true),
            "{got}"
        );
    }
    assert_eq!(browser(p.web, A, "POST", on_web, &[], &once).await.0, 409);
    assert_eq!(
        approvals_sent(&p.rig.a),
        [r#"{"choice":"once","execution_generation":1,"request_id":"ev_a"}"#]
    );
    assert!(approvals_sent(&p.rig.b).is_empty());
}

#[tokio::test]
async fn prompts_from_a_poll_and_a_session_stream_can_be_answered() {
    let p = phone().await;
    let (_, key) = make_key(p.web, A).await;
    app(p.app, &key, "POST", "/v1/runs", r#"{"input":"x"}"#).await;
    assert_eq!(app(p.app, &key, "GET", "/v1/runs/run_a", "").await.0, 200);
    let (status, _) = app(
        p.app,
        &key,
        "POST",
        "/v1/runs/run_a/approval",
        &answer_body("polled_a", 1, "deny"),
    )
    .await;
    assert_eq!(status, 200);

    app(p.app, &key, "POST", "/api/sessions", "{}").await;
    p.rig.a.release.notify_one();
    let (status, stream) = app(
        p.app,
        &key,
        "POST",
        "/api/sessions/sess_a/chat/stream",
        r#"{"message":"x"}"#,
    )
    .await;
    assert_eq!(status, 200, "{stream}");
    let (status, got) = app(
        p.app,
        &key,
        "POST",
        "/v1/runs/streamrun_a/approval",
        &answer_body("stream_a", 1, "once"),
    )
    .await;
    assert_eq!(status, 200, "{got}");
}

#[tokio::test]
async fn an_answer_that_could_not_be_sent_is_not_used_up() {
    let p = phone().await;
    let (_, key) = make_key(p.web, A).await;
    app(p.app, &key, "POST", "/v1/runs", r#"{"input":"x"}"#).await;
    app(p.app, &key, "GET", "/v1/runs/run_a/events", "").await;
    // The same gateway state, with A's instance gone.
    let table = PathBuf::from(&p.rig.env["NOEVIA_HERMES_UPSTREAMS_FILE"]);
    let good = fs::read_to_string(&table).unwrap();
    let dead = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    write_private(&table, &format!("{} {dead}\n", p.rig.a.profile), 0o644);
    let (_, app_down) = start_both(&p.rig.env).await;
    let body = answer_body("ev_a", 1, "once");
    let path = "/v1/runs/run_a/approval";
    assert_eq!(app(app_down, &key, "POST", path, &body).await.0, 502);
    write_private(&table, &good, 0o644);
    assert_eq!(app(p.app, &key, "POST", path, &body).await.0, 200);
}
