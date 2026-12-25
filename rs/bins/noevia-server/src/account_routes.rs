//! M3 (permanent since sbstndalton/noevia#1071): the front answers sign-in and the account routes itself
//! (crates/server-account) instead of proxying them. What the route module would hand on to a
//! later Node module ([`server_account::Outcome::Pass`]) still goes to Node, with the body the
//! front already read.
//!
//! The client address is the front's own peer (or, with TRUST_PROXY, the rightmost
//! X-Forwarded-For entry), so per-address sign-in limits and audit addresses are per client even
//! without TRUST_PROXY (sbstndalton/noevia#1245): Node behind the front saw only loopback.

use crate::reply;
use crate::serve::Conn;
use crate::App;
use axum::body::Body;
use axum::http::{header, HeaderValue, Request, Response, StatusCode};
use axum::response::IntoResponse;
use http_body_util::BodyExt;
use server_account::{Account, Outcome, Settings, BODY_LIMIT};
use server_auth::{Authenticator, Creds};
use std::sync::{Arc, Mutex};

pub struct AccountLayer {
    settings: Option<Settings>,
    auth: Option<server_auth::AuthConfig>,
    /// Built on first use, once the writer opens, and kept: it holds the rate limiters.
    slot: Mutex<Option<Arc<Account>>>,
}

impl AccountLayer {
    pub fn new(config: &crate::config::Config) -> Self {
        AccountLayer {
            settings: config.account.clone(),
            auth: config.auth.clone().ok(),
            slot: Mutex::new(None),
        }
    }

    fn account(&self, app: &App, now: i64) -> Option<Arc<Account>> {
        let mut slot = self.slot.lock().ok()?;
        if let Some(a) = slot.as_ref() {
            return Some(Arc::clone(a));
        }
        let (settings, auth, switch) = (
            self.settings.clone()?,
            self.auth.clone()?,
            app.writes.switch(),
        );
        let writer = app.writes.writer().ok()?;
        let a = Account::new(
            writer,
            Arc::new(Authenticator::new(auth)),
            settings,
            switch,
            now,
        );
        let a = Arc::new(match &app.feature_context {
            Some(context) => a.with_feature_context(context.controller()),
            None => a,
        });
        *slot = Some(Arc::clone(&a));
        Some(a)
    }
}

fn first_header(h: &axum::http::HeaderMap, name: header::HeaderName) -> String {
    h.get(name)
        .map(|v| server_auth::request::latin1(v.as_bytes()))
        .unwrap_or_default()
}

/// Reads at most `limit` + 1 bytes of the body.
pub(crate) async fn read_body(body: Body, limit: usize) -> Result<server_account::Body, ()> {
    let mut out = server_account::Body::default();
    let mut body = body;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| ())?;
        if let Ok(data) = frame.into_data() {
            out.bytes.extend_from_slice(&data);
            if out.bytes.len() > limit {
                out.over = true;
                out.bytes.truncate(limit + 1);
                break;
            }
        }
    }
    Ok(out)
}

/// One request for a Rust-owned account route; `path` is the WHATWG pathname.
pub async fn serve(app: &Arc<App>, conn: Conn, req: Request<Body>, path: String) -> Response<Body> {
    let request_started = std::time::Instant::now();
    let now = crate::identity::now_ms();
    let (parts, body) = req.into_parts();
    // The account's own preference files (chat framing; the chat vault mirror, #2190 round 3).
    let mirror = path == server_account::vault_mirror::PATH;
    let framing = path == "/api/chat-framing/preferences"
        || path == server_account::memory_settings::PATH
        || mirror;
    let features = server_account::features::owns(&path);
    let forwarded = parts
        .headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(", ");
    let mut request = server_account::Request {
        method: parts.method.as_str().to_string(),
        path: path.clone(),
        creds: Creds::from_headers(
            parts.method.as_str(),
            parts
                .headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_bytes())),
        ),
        user_agent: first_header(&parts.headers, header::USER_AGENT),
        content_type: first_header(&parts.headers, header::CONTENT_TYPE),
        client_ip: server_account::util::client_address(
            conn.peer.ip(),
            (!forwarded.is_empty()).then_some(forwarded.as_str()),
            app.config.trust_proxy,
        ),
        body: server_account::Body::default(),
    };
    let device = path.starts_with("/api/") && server_account::device_route(&path);
    let mut device_admission = None;
    let mut device_body_limit = None;
    if device {
        let layer = Arc::clone(&app.accounts);
        let owner = Arc::clone(app);
        let header_request = request.clone();
        let preflight = tokio::task::spawn_blocking(move || {
            let account = layer.account(&owner, now)?;
            let clock = || {
                crate::identity::now_ms().max(now.saturating_add(
                    i64::try_from(request_started.elapsed().as_millis()).unwrap_or(i64::MAX),
                ))
            };
            Some(account.device_preflight(&header_request, clock))
        })
        .await
        .ok()
        .flatten();
        match preflight {
            Some(server_account::DevicePreflight::Accepted {
                admission,
                body_limit,
            }) => {
                device_admission = Some(admission);
                device_body_limit = body_limit;
            }
            Some(server_account::DevicePreflight::Refused(reply)) => {
                return account_response(reply)
            }
            None => return crate::identity::Rejection::Unavailable.into_response(),
        }
    }
    // Whether this caller may open embedded workspaces: admin browser cookie session only,
    // matching workspace_proxy.rs (`gate_embedded_blocking` + Role::Admin, noevia#3777).
    let mut viewer_may_open_workspaces = false;
    let mut viewer_id: Option<String> = None;
    // Who `/api/missions` answers: only they are told the switch exists.
    let mut viewer_may_use_missions = false;
    // Who may watch Novie's screen: nobody else is told that it exists.
    let mut viewer_may_watch_novie = false;
    // Whose Agents tab is Novie: the same.
    let mut viewer_talks_to_novie = false;
    if framing || features {
        let layer = Arc::clone(&app.identity);
        let creds = crate::identity::creds_of(&parts);
        let gate_path = path.clone();
        match tokio::task::spawn_blocking(move || layer.gate_current_blocking(&creds, &gate_path))
            .await
        {
            Ok(Ok(identity)) => {
                viewer_may_open_workspaces = identity.user.role == server_auth::Role::Admin
                    && matches!(identity.credential, server_auth::Credential::Session { .. });
                viewer_may_use_missions = viewer_may_open_workspaces
                    && identity.account_role == server_auth::Role::Admin
                    && app.config.missions_owner.as_deref() == Some(identity.user.id.as_str());
                viewer_may_watch_novie = viewer_may_open_workspaces
                    && identity.account_role == server_auth::Role::Admin
                    && (app.config.novie_screen.as_ref())
                        .is_some_and(|s| s.is_for(&identity.user.id));
                viewer_talks_to_novie = viewer_may_open_workspaces
                    && identity.account_role == server_auth::Role::Admin
                    && (app.config.novie_tab.as_ref()).is_some_and(|s| s.is_for(&identity.user.id));
                viewer_id = Some(identity.user.id.clone());
                if features
                    && path != "/api/features"
                    && identity.user.role != server_auth::Role::Admin
                {
                    return reply::error(StatusCode::FORBIDDEN, "Administrator required", true);
                }
            }
            Ok(Err(rejected)) => return rejected.into_response(),
            Err(_) => return crate::identity::Rejection::Unavailable.into_response(),
        }
    }
    // `agents` says whether THIS caller may use /api/agents/*, by the same rule agents_routes.rs
    // applies (switch on, `enabled`, account in the administrator's `allowedUsers`). Everyone else,
    // and any store error, keeps `false`, so the client never shows a surface that would 404.
    let viewer_agents_allowed = match (
        features && app.config.agents_feed,
        app.agents.clone(),
        viewer_id,
    ) {
        (true, Some(svc), Some(uid)) => tokio::task::spawn_blocking(move || {
            svc.store.admin().map(|a| a.allows(&uid)).unwrap_or(false)
        })
        .await
        .unwrap_or(false),
        _ => false,
    };
    if features
        && path.starts_with("/api/admin/features/")
        && server_account::features::decode_suffix(&path).is_err()
    {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    }
    // Node never calls readJson for framing GET or unsupported methods. Header
    // admission precedes PUT body polling, including transport failures.
    let feature_body =
        features && path.starts_with("/api/admin/features/") && parts.method == "PUT";
    let body = if (framing && parts.method != "PUT")
        || (features && !feature_body)
        || (device && device_body_limit.is_none())
    {
        server_account::Body::default()
    } else {
        match read_body(body, device_body_limit.unwrap_or(BODY_LIMIT)).await {
            Ok(body) => body,
            Err(()) => {
                return reply::error(
                    StatusCode::BAD_REQUEST,
                    if features {
                        "invalid JSON"
                    } else if mirror {
                        "Invalid mirror preferences"
                    } else if framing {
                        "Invalid framing preferences"
                    } else {
                        "invalid request body"
                    },
                    true,
                )
            }
        }
    };
    request.body = body;
    // Signing out also ends the unlock of the Agents tab in this browser (novie_tab.rs).
    let novie_pass = if path == crate::novie_tab::SIGN_OUT && parts.method == "POST" {
        crate::novie_tab::before_sign_out(app, &request.creds).await
    } else {
        None
    };
    let layer = Arc::clone(&app.accounts);
    let app2 = Arc::clone(app);
    let outcome = tokio::task::spawn_blocking(move || {
        let account = layer.account(&app2, now)?;
        let clock = || {
            crate::identity::now_ms().max(now.saturating_add(
                i64::try_from(request_started.elapsed().as_millis()).unwrap_or(i64::MAX),
            ))
        };
        let outcome = if let Some(admission) = device_admission {
            account.handle_with_device_admission(&request, clock, admission)
        } else if framing || features {
            // The live clock is first sampled INSIDE public Account entry,
            // after body and lazy Account initialization, then before/after
            // all initial auth and final writer admission waits.
            account.handle_with_clock(&request, clock)
        } else {
            account.handle(&request, now)
        };
        Some((outcome, request))
    })
    .await
    .ok()
    .flatten();
    let Some((outcome, request)) = outcome else {
        return reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Sign-in is unavailable right now. Try again shortly.",
            true,
        );
    };
    // `/app/hermes/` remembers whether any app token exists (workspace_token.rs).
    if request.method != "GET" && request.path.starts_with("/api/admin/service-tokens") {
        app.hermes_limits.forget_grants();
    }
    match outcome {
        Outcome::Reply(r) => {
            let r = crate::chat_model::with_flag(
                crate::chat_model::flag_live(app.config.per_chat_model),
                &request.method,
                &request.path,
                r,
            );
            let r = crate::chat_model::with_flag_named(
                crate::specialists_routes::serves_runs(),
                &request.method,
                &request.path,
                "specialistRuns",
                r,
            );
            let r = crate::chat_model::set_flag(
                &request.method,
                &request.path,
                "agents",
                viewer_agents_allowed,
                r,
            );
            // The workspace switcher asks an app's address only when the server says the app is
            // configured and this person may open it (the gateway serves apps to administrators only).
            let r = crate::chat_model::with_flag_named(
                viewer_may_open_workspaces && app.config.workspace_hermes.is_some(),
                &request.method,
                &request.path,
                "workspaceHermes",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                viewer_may_open_workspaces && app.config.workspace_n8n.is_some(),
                &request.method,
                &request.path,
                "workspaceN8n",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                viewer_may_open_workspaces && app.config.workspace_novies_place.is_some(),
                &request.method,
                &request.path,
                "workspaceNoviesPlace",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                viewer_may_watch_novie,
                &request.method,
                &request.path,
                crate::novie_screen::FLAG,
                r,
            );
            let r = crate::chat_model::with_flag_named(
                viewer_talks_to_novie,
                &request.method,
                &request.path,
                crate::novie_tab::FLAG,
                r,
            );
            let r = crate::chat_model::with_flag_named(
                viewer_talks_to_novie
                    && (app.config.novie_tab.as_ref())
                        .is_some_and(crate::novie_tab::Settings::hears),
                &request.method,
                &request.path,
                crate::novie_tab::hear::FLAG,
                r,
            );
            let r = crate::chat_model::with_flag_named(
                viewer_may_watch_novie
                    && (app.config.novie_screen.as_ref())
                        .is_some_and(crate::novie_screen::Settings::has_hand),
                &request.method,
                &request.path,
                crate::novie_hand::FLAG,
                r,
            );
            // Noevia's own workflows are admin only, so the page is offered to the same viewers.
            let r = crate::chat_model::with_flag_named(
                viewer_may_open_workspaces && app.config.native_workflows,
                &request.method,
                &request.path,
                "nativeWorkflows",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                app.config.ai_providers,
                &request.method,
                &request.path,
                "aiProviders",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                app.config.ai_slots,
                &request.method,
                &request.path,
                "aiSlots",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                app.config.ai_pane && app.config.ai_providers,
                &request.method,
                &request.path,
                "aiPane",
                r,
            );
            let r = crate::chat_model::with_flag_named(
                app.config.memory_settings,
                &request.method,
                &request.path,
                "memorySettings",
                r,
            );
            // #4022: the web client shows the subscription sign-in rows (Settings > Providers, the AI pane) only when
            // `/api/features` says `cliSignIn`; without this the operator switch turned the routes on but the page never
            // showed a Sign in button, so only the API-key providers were reachable.
            let r = crate::chat_model::with_flag_named(
                app.config.cli_sign_in,
                &request.method,
                &request.path,
                "cliSignIn",
                r,
            );
            let r = if viewer_may_use_missions {
                r
            } else {
                crate::chat_model::drop_flag(&request.method, &request.path, "agentMissions", r)
            };
            let signed_out = r.status == 200;
            let mut res = account_response(r);
            if let Some(pass) = novie_pass.filter(|_| signed_out) {
                crate::novie_tab::after_sign_out(app, pass, &mut res);
            }
            res
        }
        Outcome::Pass => {
            if request.body.over {
                return reply::error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request exceeds size limit",
                    true,
                );
            }
            let req = Request::from_parts(parts, Body::from(request.body.bytes));
            app.proxy.forward(conn.peer, req).await
        }
    }
}

fn account_response(r: server_account::Reply) -> Response<Body> {
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut res = reply::json_text(status, r.body, true);
    let h = res.headers_mut();
    for c in r.cookies {
        if let Ok(v) = HeaderValue::from_str(&c) {
            h.append(header::SET_COOKIE, v);
        }
    }
    for (k, v) in r.headers {
        if let (Ok(k), Ok(v)) = (
            header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            h.insert(k, v);
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use server_store::{db_path, rusqlite::Connection};
    use std::{
        pin::Pin,
        sync::atomic::{AtomicBool, Ordering},
        task::{Context, Poll},
    };
    type Error = Box<dyn std::error::Error>;
    struct Pending(Arc<AtomicBool>);
    impl http_body::Body for Pending {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            self.0.store(true, Ordering::SeqCst);
            Poll::Pending
        }
    }
    fn fixture() -> Result<(tempfile::TempDir, Connection, Arc<App>), Error> {
        let dir = tempfile::tempdir()?;
        let db = Connection::open(db_path(dir.path()))?;
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))?;
        let now = crate::identity::now_ms();
        let uid = "00000000-0000-4000-8000-000000000001";
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,'Synthetic','synthetic','Synthetic','admin','unused','wa',?2,?2)",(uid,now))?;
        db.execute("INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,?3,?4,?4,?5,'Synthetic','127.0.0.1')",(server_auth::js::digest("synthetic-session"),uid,server_auth::js::digest("synthetic-csrf"),now,now+60_000))?;
        db.execute(
            "INSERT INTO settings(key,value) VALUES('feature:nativeClientAuth','true')",
            [],
        )?;
        let config = crate::config::Config::from_lookup(|key| match key {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("11111111111111111111111111111111".into()),
            "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
            "TRUST_PROXY" => Some("true".into()),
            _ => None,
        })?;
        let app = App::new(config);
        Ok((dir, db, app))
    }
    #[tokio::test]
    async fn all_feature_namespaces_preserve_header_and_method_before_body_order(
    ) -> Result<(), Error> {
        let (_dir, db, app) = fixture()?;
        for (method, path, signed, member, status) in [
            ("GET", "/api/features", false, false, 401),
            ("PUT", "/api/admin/features/previews", false, false, 401),
            ("GET", "/api/features", true, false, 503),
            ("POST", "/api/features", true, false, 405),
            ("PUT", "/api/admin/features", true, false, 405),
            ("GET", "/api/admin/features/previews", true, false, 405),
            ("GET", "/api/admin/features/%", true, false, 500),
            ("PUT", "/api/admin/features/previews", true, true, 403),
        ] {
            db.execute(
                "UPDATE users SET role=?1",
                [if member { "member" } else { "admin" }],
            )?;
            let polled = Arc::new(AtomicBool::new(false));
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header("origin", "https://noevia.example.test");
            if signed {
                request = request
                    .header(
                        "cookie",
                        "cowork_session=synthetic-session; cowork_csrf=synthetic-csrf",
                    )
                    .header("x-csrf-token", "synthetic-csrf");
            }
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                serve(
                    &app,
                    Conn {
                        peer: "127.0.0.1:12345".parse()?,
                        local: None,
                    },
                    request.body(Body::new(Pending(Arc::clone(&polled))))?,
                    path.into(),
                ),
            )
            .await?;
            assert_eq!(response.status().as_u16(), status, "{method} {path}");
            assert!(!polled.load(Ordering::SeqCst), "{method} {path}");
        }
        Ok(())
    }
    fn register(app: &Arc<App>) -> Result<Arc<server_account::feature_context::Controller>, Error> {
        use server_account::feature_context::{
            source_fingerprint, BootFacts, BrowserFact, Cancellation, ContextSource, Control,
            Registration, Snapshot,
        };
        let controller = app
            .feature_context
            .as_ref()
            .ok_or("missing runtime")?
            .controller();
        let writer = app.writes.writer()?;
        let snapshot = writer.read(|r| {
            Ok(Snapshot {
                decision: source_fingerprint(r, ContextSource::Decision)?,
                machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                choice: None,
                system_one_unconfigured: true,
            })
        })?;
        let facts = BootFacts {
            env: [None; 27],
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: true,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: "00000000-0000-4000-8000-000000000003".parse()?,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
            cancelled: cancel.signal(),
        };
        let result = controller.register(
            &writer,
            &control,
            Registration {
                boot: "00000000-0000-4000-8000-000000000001".parse()?,
                session: "00000000-0000-4000-8000-000000000002".parse()?,
                facts: facts.clone(),
                snapshot,
            },
            |tx| {
                server_account::feature_context::startup::initialize(
                    tx,
                    &facts,
                    crate::identity::now_ms(),
                )
            },
        )?;
        assert!(matches!(
            result,
            server_account::feature_context::Reply::Ready(_)
        ));
        Ok(controller)
    }
    fn connection() -> Result<Conn, Error> {
        Ok(Conn {
            peer: "127.0.0.1:12345".parse()?,
            local: None,
        })
    }
    #[tokio::test]
    async fn device_off_unknown_auth_origin_and_method_refuse_without_body_poll(
    ) -> Result<(), Error> {
        let (_dir, db, app) = fixture()?;
        for path in ["/api/auth/device/code", "/api/auth/device/approve"] {
            let polled = Arc::new(AtomicBool::new(false));
            let request = Request::post(path).body(Body::new(Pending(Arc::clone(&polled))))?;
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                serve(&app, connection()?, request, path.into()),
            )
            .await?;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(!polled.load(Ordering::SeqCst));
        }
        register(&app)?;
        for (method, path, signed, origin, status) in [
            (
                "GET",
                "/api/auth/device/code",
                false,
                "https://noevia.example.test",
                405,
            ),
            (
                "GET",
                "/api/auth/device/token",
                false,
                "https://noevia.example.test",
                405,
            ),
            (
                "POST",
                "/api/auth/device/code",
                false,
                "https://other.example.test",
                403,
            ),
            (
                "POST",
                "/api/auth/device/lookup",
                false,
                "https://noevia.example.test",
                401,
            ),
            (
                "GET",
                "/api/auth/device/approve",
                true,
                "https://noevia.example.test",
                405,
            ),
            (
                "POST",
                "/api/auth/device/approve",
                true,
                "https://other.example.test",
                403,
            ),
            (
                "GET",
                "/api/auth/devices",
                true,
                "https://noevia.example.test",
                200,
            ),
        ] {
            let polled = Arc::new(AtomicBool::new(false));
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header("origin", origin);
            if signed {
                request = request
                    .header(
                        "cookie",
                        "cowork_session=synthetic-session; cowork_csrf=synthetic-csrf",
                    )
                    .header("x-csrf-token", "synthetic-csrf");
            }
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                serve(
                    &app,
                    connection()?,
                    request.body(Body::new(Pending(Arc::clone(&polled))))?,
                    path.into(),
                ),
            )
            .await?;
            assert_eq!(response.status().as_u16(), status, "{method} {path}");
            assert!(!polled.load(Ordering::SeqCst));
        }
        db.execute(
            "UPDATE settings SET value='false' WHERE key='feature:nativeClientAuth'",
            [],
        )?;
        let polled = Arc::new(AtomicBool::new(false));
        let request =
            Request::post("/api/auth/device/code").body(Body::new(Pending(Arc::clone(&polled))))?;
        assert_eq!(
            serve(&app, connection()?, request, "/api/auth/device/code".into())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(!polled.load(Ordering::SeqCst));
        Ok(())
    }
    struct HeldBody {
        entered: Option<tokio::sync::oneshot::Sender<()>>,
        release: tokio::sync::oneshot::Receiver<()>,
        done: bool,
    }
    impl http_body::Body for HeldBody {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            use std::future::Future;
            if self.done {
                return Poll::Ready(None);
            }
            if let Some(tx) = self.entered.take() {
                let _ = tx.send(());
            }
            match Pin::new(&mut self.release).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(())) => {
                    self.done = true;
                    Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from_static(
                        br#"{"client_name":"Synthetic"}"#,
                    )))))
                }
                Poll::Ready(Err(_)) => {
                    self.done = true;
                    Poll::Ready(Some(Err(std::io::Error::other("test body released"))))
                }
            }
        }
    }
    struct OwnRequest(tokio::task::AbortHandle);
    impl Drop for OwnRequest {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    #[tokio::test]
    async fn device_header_admission_survives_body_wait_and_off_on_never_revives_it(
    ) -> Result<(), Error> {
        let (_dir, db, app) = fixture()?;
        let controller = register(&app)?;
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let request = Request::post("/api/auth/device/code")
            .header("origin", "https://noevia.example.test")
            .header("content-type", "application/json")
            .body(Body::new(HeldBody {
                entered: Some(entered_tx),
                release: release_rx,
                done: false,
            }))?;
        let owner = Arc::clone(&app);
        let conn = connection()?;
        let request = tokio::spawn(async move {
            serve(&owner, conn, request, "/api/auth/device/code".into()).await
        });
        let _owned = OwnRequest(request.abort_handle());
        tokio::time::timeout(std::time::Duration::from_secs(3), entered_rx).await??;
        let writer = app.writes.writer()?;
        let old = writer.read(|r| controller.admission(r))?;
        controller.mutate(&writer, old, true, |tx| {
            tx.set_feature_enabled(
                server_store::RustFeatureSettings::owned(),
                server_features::Feature::NativeClientAuth,
                false,
            )?;
            server_account::feature_context::startup::revoke_all(
                tx,
                None,
                crate::identity::now_ms(),
            )
        })?;
        let next = writer.read(|r| controller.admission(r))?;
        controller.mutate(&writer, next, false, |tx| {
            tx.set_feature_enabled(
                server_store::RustFeatureSettings::owned(),
                server_features::Feature::NativeClientAuth,
                true,
            )
        })?;
        release_tx.send(()).map_err(|_| "body closed")?;
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(3), request)
                .await??
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM device_authorizations", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        let fresh = Request::post("/api/auth/device/code")
            .header("origin", "https://noevia.example.test")
            .header("content-type", "application/json")
            .body(Body::from(br#"{"client_name":"Synthetic"}"#.as_slice()))?;
        assert_eq!(
            serve(&app, connection()?, fresh, "/api/auth/device/code".into())
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM device_authorizations", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    /// noevia#3777: GET /api/features publishes workspaceHermes / workspaceN8n only when that
    /// workspace upstream is configured AND the caller is an admin with a browser cookie session.
    /// Members (and unconfigured workspaces) never see the flag so the UI never probes /app/*/.
    #[tokio::test]
    async fn features_publishes_workspace_flags_only_for_configured_admin_sessions(
    ) -> Result<(), Error> {
        use http_body_util::BodyExt;

        let dir = tempfile::tempdir()?;
        let db = Connection::open(db_path(dir.path()))?;
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))?;
        let now = crate::identity::now_ms();
        let uid = "00000000-0000-4000-8000-000000000001";
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,'Synthetic','synthetic','Synthetic','admin','unused','wa',?2,?2)",
            (uid, now),
        )?;
        db.execute(
            "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,?3,?4,?4,?5,'Synthetic','127.0.0.1')",
            (
                server_auth::js::digest("synthetic-session"),
                uid,
                server_auth::js::digest("synthetic-csrf"),
                now,
                now + 60_000,
            ),
        )?;
        db.execute(
            "INSERT INTO settings(key,value) VALUES('feature:agentMissions','true')",
            [],
        )?;
        // A second data folder for a second front: two cannot share one.
        let second = tempfile::tempdir()?;
        let copy = db_path(second.path());
        db.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
        Connection::open(&copy)?.pragma_update(None, "journal_mode", "WAL")?;
        // n8n configured, hermes NOT configured (mirrors production).
        let owner = std::cell::Cell::new(uid);
        let data = std::cell::Cell::new(dir.path());
        let lookup = |key: &str| match key {
            "NOEVIA_MISSIONS_OWNER" => Some(owner.get().to_owned()),
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(data.get().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("11111111111111111111111111111111".into()),
            "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
            "TRUST_PROXY" => Some("true".into()),
            "NOEVIA_WORKSPACE_N8N_UPSTREAM" => Some("http://127.0.0.1:5678".into()),
            "NOEVIA_FEATURE_NATIVE_WORKFLOWS" => Some("1".into()),
            _ => None,
        };
        let app = App::new(crate::config::Config::from_lookup(lookup)?);
        let _controller = register(&app)?;
        owner.set("00000000-0000-4000-8000-000000000002");
        data.set(second.path());
        let other = App::new(crate::config::Config::from_lookup(lookup)?);
        let _other_controller = register(&other)?;

        async fn fetch_flags(app: &Arc<App>) -> Result<serde_json::Value, Error> {
            let req = Request::get("/api/features")
                .header("origin", "https://noevia.example.test")
                .header(
                    "cookie",
                    "cowork_session=synthetic-session; cowork_csrf=synthetic-csrf",
                )
                .body(Body::empty())?;
            let res = serve(app, connection()?, req, "/api/features".into()).await;
            assert_eq!(res.status(), StatusCode::OK);
            let body = res.into_body().collect().await?.to_bytes();
            let parsed: serde_json::Value = serde_json::from_slice(&body)?;
            Ok(parsed
                .get("flags")
                .cloned()
                .unwrap_or(serde_json::Value::Null))
        }

        // 1. Admin browser session: n8n offered, unconfigured hermes NOT offered, agents off.
        let admin_flags = fetch_flags(&app).await?;
        assert_eq!(
            admin_flags
                .get("workspaceN8n")
                .and_then(serde_json::Value::as_bool),
            Some(true),
            "{admin_flags}"
        );
        assert!(
            admin_flags.get("workspaceHermes").is_none(),
            "{admin_flags}"
        );
        assert_eq!(
            admin_flags
                .get("agents")
                .and_then(serde_json::Value::as_bool),
            Some(false),
            "{admin_flags}"
        );

        assert_eq!(
            admin_flags
                .get("nativeWorkflows")
                .and_then(serde_json::Value::as_bool),
            Some(true),
            "{admin_flags}"
        );

        assert_eq!(
            admin_flags
                .get("agentMissions")
                .and_then(serde_json::Value::as_bool),
            Some(true),
            "{admin_flags}"
        );

        // Another administrator than the sandbox's owner is not told either.
        let flags = fetch_flags(&other).await?;
        assert!(flags.get("workspaceN8n").is_some(), "{flags}");
        assert!(flags.get("agentMissions").is_none(), "{flags}");

        // 2. Member browser session: neither workspace is offered (even though n8n is configured).
        db.execute("UPDATE users SET role='member'", [])?;
        let member_flags = fetch_flags(&app).await?;
        assert!(member_flags.get("workspaceN8n").is_none(), "{member_flags}");
        // `/api/missions` answers a member 404, so the switch is not listed to them either.
        assert!(
            member_flags.get("agentMissions").is_none(),
            "{member_flags}"
        );
        assert!(
            member_flags.get("nativeWorkflows").is_none(),
            "{member_flags}"
        );
        assert!(
            member_flags.get("workspaceHermes").is_none(),
            "{member_flags}"
        );
        assert_eq!(
            member_flags
                .get("agents")
                .and_then(serde_json::Value::as_bool),
            Some(false),
            "{member_flags}"
        );

        Ok(())
    }

    /// T2 finding #3 (noevia#3777): unauthenticated callers (401), admin device tokens (`Credential::Device`),
    /// admin service tokens (`service:*`), and admin legacy bearer tokens (`Credential::Legacy`) must never
    /// receive `workspaceHermes` or `workspaceN8n` even when both workspace upstreams are configured.
    #[tokio::test]
    async fn features_never_publishes_workspace_flags_for_unauthenticated_device_service_or_legacy(
    ) -> Result<(), Error> {
        use http_body_util::BodyExt;

        let dir = tempfile::tempdir()?;
        let db = Connection::open(db_path(dir.path()))?;
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))?;
        let now = crate::identity::now_ms();
        let uid = "00000000-0000-4000-8000-000000000002";
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,'Admin','admin','Admin','admin','unused','wa',?2,?2)",
            (uid, now),
        )?;
        db.execute(
            "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip) VALUES(?1,?2,?3,?4,?4,?5,'Synthetic','127.0.0.1')",
            (
                server_auth::js::digest("admin-cookie-session"),
                uid,
                server_auth::js::digest("admin-cookie-csrf"),
                now,
                now + 60_000,
            ),
        )?;
        // Enable nativeClientAuth via stored feature setting so register(&app) keeps device_grants intact.
        db.execute(
            "INSERT INTO settings(key,value) VALUES('feature:nativeClientAuth','true')",
            [],
        )?;
        // Admin Credential::Device (non-service) grant + access token.
        db.execute(
            "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent) VALUES('grant-dev',?1,'qa-native-app',?2,?2,?3,'127.0.0.1','Synthetic')",
            (uid, now, now + 60_000),
        )?;
        db.execute(
            "INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,'grant-dev','access',?2,?3)",
            (
                server_auth::js::digest("nva_synthetic-admin-device"),
                now,
                now + 60_000,
            ),
        )?;
        // Admin service:* token grant + access token.
        db.execute(
            "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent) VALUES('grant-svc',?1,'service:qa:agent+chat',?2,?2,?3,'127.0.0.1','Synthetic')",
            (uid, now, now + 60_000),
        )?;
        db.execute(
            "INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,'grant-svc','access',?2,?3)",
            (
                server_auth::js::digest("nvs_synthetic-admin-service"),
                now,
                now + 60_000,
            ),
        )?;

        let config = crate::config::Config::from_lookup(|key| match key {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("22222222222222222222222222222222".into()),
            "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
            "TRUST_PROXY" => Some("true".into()),
            "UI_AUTH_TOKEN" => Some("synthetic-legacy-admin-token".into()),
            "LEGACY_AUTH_COMPAT" => Some("true".into()),
            "NOEVIA_WORKSPACE_N8N_UPSTREAM" => Some("http://127.0.0.1:5678".into()),
            "NOEVIA_WORKSPACE_HERMES_UPSTREAM" => Some("http://127.0.0.1:5679".into()),
            _ => None,
        })?;
        let app = App::new(config);
        let _controller = register(&app)?;

        // Sanity baseline: admin browser cookie session sees both configured workspaces.
        let cookie_req = Request::get("/api/features")
            .header("origin", "https://noevia.example.test")
            .header(
                "cookie",
                "cowork_session=admin-cookie-session; cowork_csrf=admin-cookie-csrf",
            )
            .body(Body::empty())?;
        let cookie_res = serve(&app, connection()?, cookie_req, "/api/features".into()).await;
        assert_eq!(cookie_res.status(), StatusCode::OK);
        let cookie_body: serde_json::Value =
            serde_json::from_slice(&cookie_res.into_body().collect().await?.to_bytes())?;
        assert_eq!(
            cookie_body
                .get("flags")
                .and_then(|f| f.get("workspaceN8n"))
                .and_then(serde_json::Value::as_bool),
            Some(true),
            "{cookie_body}"
        );
        assert_eq!(
            cookie_body
                .get("flags")
                .and_then(|f| f.get("workspaceHermes"))
                .and_then(serde_json::Value::as_bool),
            Some(true),
            "{cookie_body}"
        );

        // 1. Unauthenticated caller: 401 Unauthorized, no workspace flags published.
        let anon_req = Request::get("/api/features").body(Body::empty())?;
        let anon_res = serve(&app, connection()?, anon_req, "/api/features".into()).await;
        assert_eq!(anon_res.status(), StatusCode::UNAUTHORIZED);
        let anon_text =
            String::from_utf8_lossy(&anon_res.into_body().collect().await?.to_bytes()).into_owned();
        assert!(!anon_text.contains("workspaceN8n"), "{anon_text}");
        assert!(!anon_text.contains("workspaceHermes"), "{anon_text}");

        // 2. Admin Credential::Device (`nva_...`): 200 OK, neither workspace flag published.
        let dev_req = Request::get("/api/features")
            .header("authorization", "Bearer nva_synthetic-admin-device")
            .body(Body::empty())?;
        let dev_res = serve(&app, connection()?, dev_req, "/api/features".into()).await;
        assert_eq!(dev_res.status(), StatusCode::OK);
        let dev_body: serde_json::Value =
            serde_json::from_slice(&dev_res.into_body().collect().await?.to_bytes())?;
        assert!(
            dev_body
                .get("flags")
                .and_then(|f| f.get("workspaceN8n"))
                .is_none(),
            "{dev_body}"
        );
        assert!(
            dev_body
                .get("flags")
                .and_then(|f| f.get("workspaceHermes"))
                .is_none(),
            "{dev_body}"
        );

        // 3. Admin service:* token (`nvs_...`): denied (403 Forbidden), no workspace flags published.
        let svc_req = Request::get("/api/features")
            .header("authorization", "Bearer nvs_synthetic-admin-service")
            .body(Body::empty())?;
        let svc_res = serve(&app, connection()?, svc_req, "/api/features".into()).await;
        assert_eq!(svc_res.status(), StatusCode::FORBIDDEN);
        let svc_text =
            String::from_utf8_lossy(&svc_res.into_body().collect().await?.to_bytes()).into_owned();
        assert!(!svc_text.contains("workspaceN8n"), "{svc_text}");
        assert!(!svc_text.contains("workspaceHermes"), "{svc_text}");

        // 4. Admin Credential::Legacy (`UI_AUTH_TOKEN` + `LEGACY_AUTH_COMPAT`): resolves as Role::Admin
        //    without Credential::Session, so 200 OK but neither workspace flag may be published.
        let legacy_req = Request::get("/api/features")
            .header("authorization", "Bearer synthetic-legacy-admin-token")
            .body(Body::empty())?;
        let legacy_res = serve(&app, connection()?, legacy_req, "/api/features".into()).await;
        assert_eq!(legacy_res.status(), StatusCode::OK);
        let legacy_body: serde_json::Value =
            serde_json::from_slice(&legacy_res.into_body().collect().await?.to_bytes())?;
        assert!(
            legacy_body
                .get("flags")
                .and_then(|f| f.get("workspaceN8n"))
                .is_none(),
            "Credential::Legacy must not receive workspaceN8n: {legacy_body}"
        );
        assert!(
            legacy_body
                .get("flags")
                .and_then(|f| f.get("workspaceHermes"))
                .is_none(),
            "Credential::Legacy must not receive workspaceHermes: {legacy_body}"
        );

        Ok(())
    }
}
