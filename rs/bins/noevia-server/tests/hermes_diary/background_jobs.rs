//! The proof behind every `egress::BackgroundJob`: a marked Diary text is read through the bridge,
//! then the real job runs against a server the egress rules call external. It must get through, and
//! nothing it sent may hold the marker or anything beyond its fixed requests. Renewing a stored
//! sign-in is proven beside its private code (`chatgpt_oauth_routes.rs`, `mcp_broker.rs`).
use super::review_fixes::external_allowed;
use super::*;
use axum::{body::Bytes, extract::State, http::Request as HttpRequest};
use noevia_server::egress::BackgroundJob;
use std::sync::Mutex;

#[derive(Clone, Debug)]
struct Sent {
    method: String,
    target: String,
    headers: Vec<String>,
    body: String,
}

type Seen = Arc<Mutex<Vec<Sent>>>;
type Answer = fn(&str) -> Value;

async fn answer(
    State((seen, reply)): State<(Seen, Answer)>,
    req: HttpRequest<axum::body::Body>,
) -> Json<Value> {
    let (parts, body) = req.into_parts();
    let body: Bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    let body = String::from_utf8_lossy(&body).into_owned();
    let out = reply(&body);
    seen.lock().unwrap().push(Sent {
        method: parts.method.to_string(),
        target: parts.uri.to_string(),
        headers: parts
            .headers
            .iter()
            .map(|(k, v)| format!("{k}: {}", String::from_utf8_lossy(v.as_bytes())))
            .collect(),
        body,
    });
    Json(out)
}

/// A server reached as `ip6-localhost`: a name the egress rules treat as external.
async fn external(reply: Answer) -> (Seen, String) {
    let seen = Seen::default();
    let l = TcpListener::bind("[::1]:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let app = Router::new()
        .fallback(answer)
        .with_state((Arc::clone(&seen), reply));
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (seen, format!("http://ip6-localhost:{port}"))
}

/// Reads the marked day through the bridge: after this the token is tainted and the server has
/// held the text.
async fn read_marked_day(b: &Booted) {
    let (_, bearer, first) =
        unlock_and_read_months(b, "job-session", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let headers = bridge_hdrs(&bearer, "job-session", SVC_A_LOCAL);
    let route = "/api/internal/hermes-diary/v1/day";
    let day = send(b.internal_addr, "GET", route, &headers, "").await;
    assert!(day.body.contains(DIARY_MARKER), "{}", day.body);
}

async fn boot_job(dir: &Path, policy: &str, env: &[(&str, String)]) -> Booted {
    let mut env = env.to_vec();
    env.push(("NOEVIA_DIARY_BACKGROUND_JOBS", policy.to_owned()));
    boot_inner(dir, Some("token"), None, false, None, &env).await
}

async fn wait_for(seen: &Seen, n: usize) -> Vec<Sent> {
    for _ in 0..900 {
        if seen.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    seen.lock().unwrap().clone()
}

fn assert_no_diary_text(sent: &[Sent]) {
    for s in sent {
        let all = [&[s.target.clone(), s.body.clone()], s.headers.as_slice()]
            .concat()
            .join("\n");
        assert!(!all.contains(DIARY_MARKER), "{all}");
        for private in [OWNER_A, TOK_A_LOCAL, "job-session"] {
            assert!(!all.contains(private), "{private} in {all}");
        }
    }
}

#[tokio::test]
async fn the_provider_status_poll_sends_a_bare_get_after_a_diary_read() {
    fn models(_: &str) -> Value {
        json!({ "data": [{ "id": "synthetic-model" }] })
    }
    // `block` first: the poller runs once per process, and a refused poll sends nothing.
    for (policy, reaches) in [("block", false), ("proven", true)] {
        let d = tempfile::tempdir().unwrap();
        seed(d.path());
        let (seen, origin) = external(models).await;
        let rows = json!({ "providers": [{ "id": "custom-openai", "kind": "openai",
            "label": "Synthetic", "baseUrl": format!("{origin}/v1"), "external": true,
            "enabled": true }] });
        let dir = server_projects::store::user_dir(d.path(), OWNER_A).unwrap();
        std::fs::write(dir.join("providers.json"), rows.to_string()).unwrap();
        let on = [("NOEVIA_FEATURE_AI_PROVIDERS", "1".to_owned())];
        let b = boot_job(d.path(), policy, &on).await;
        read_marked_day(&b).await;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let poller = noevia_server::provider_status::spawn(Arc::clone(&b.app), stopped).unwrap();
        let sent = if reaches {
            wait_for(&seen, 1).await
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            seen.lock().unwrap().clone()
        };
        stop.send(true).unwrap();
        poller.await.unwrap();
        let row = b.app.provider_status.get(Some(OWNER_A), "custom-openai");
        assert_eq!(!sent.is_empty(), reaches, "{policy}: {sent:?} {row:?}");
        assert_no_diary_text(&sent);
        for s in &sent {
            assert_eq!((s.method.as_str(), s.body.as_str()), ("GET", ""), "{s:?}");
            assert_eq!(s.target, "/v1/models");
        }
    }
}

#[tokio::test]
async fn tool_discovery_sends_only_its_fixed_requests_after_a_diary_read() {
    fn mcp(body: &str) -> Value {
        let ask: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let result = match ask["method"].as_str() {
            Some("initialize") => json!({ "protocolVersion": "2025-03-26", "capabilities": {},
                "serverInfo": { "name": "qa", "version": "1" } }),
            _ => json!({ "tools": [{ "name": "qa_tool", "inputSchema": { "type": "object" } }] }),
        };
        json!({ "jsonrpc": "2.0", "id": ask["id"], "result": result })
    }
    for (policy, reaches) in [("block", false), ("proven", true)] {
        let d = tempfile::tempdir().unwrap();
        seed(d.path());
        let (seen, origin) = external(mcp).await;
        let env = [
            ("MCP_SERVERS", format!("qa|{origin}/mcp")),
            ("NOEVIA_RUST_MCP_OAUTH", "1".to_owned()),
        ];
        let b = boot_job(d.path(), policy, &env).await;
        read_marked_day(&b).await;
        noevia_server::mcp_discovery_backend::warm(&b.app);
        let sent = if reaches {
            wait_for(&seen, 3).await
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            seen.lock().unwrap().clone()
        };
        assert_eq!(!sent.is_empty(), reaches, "{policy}: {sent:?}");
        assert_no_diary_text(&sent);
        let mut methods = Vec::new();
        for s in sent.iter().filter(|s| s.method == "POST") {
            let ask: Value = serde_json::from_str(&s.body).unwrap();
            let method = ask["method"].as_str().unwrap().to_owned();
            let expected = match method.as_str() {
                "initialize" => json!({ "protocolVersion": ask["params"]["protocolVersion"],
                    "capabilities": {}, "clientInfo": { "name": "noevia", "version": "1" } }),
                _ => json!({}),
            };
            assert_eq!(ask["params"], expected, "{}", s.body);
            methods.push(method);
        }
        if reaches {
            assert_eq!(
                methods[..3],
                ["initialize", "notifications/initialized", "tools/list"]
            );
        }
    }
}

#[tokio::test]
async fn a_job_without_a_proof_stays_blocked_and_a_whole_account_lock_stops_them_all() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot_job(d.path(), "", &[]).await;
    let job = BackgroundJob::ToolDiscovery;
    assert!(egress::scope_app(&b.app, external_allowed()).await);
    read_marked_day(&b).await;
    assert!(egress::scope_job(&b.app, job, external_allowed()).await);
    // The off-site copy, scheduled agents and workflows run like these three.
    assert!(!egress::scope_app(&b.app, external_allowed()).await);
    assert!(!egress::scope_tenant(&b.app, OWNER_A, external_allowed()).await);
    assert!(!external_allowed().await);
    // Work a job starts for an account is that account's, not the job's.
    let app = Arc::clone(&b.app);
    let inner = async move {
        egress::spawn_for_tenant(&app, OWNER_A, external_allowed())
            .await
            .unwrap()
    };
    assert!(!egress::scope_job(&b.app, job, inner).await);

    let locked = tempfile::tempdir().unwrap();
    seed(locked.path());
    let b = boot_job(locked.path(), "proven", &[]).await;
    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(locked.path(), OWNER_B, n, n + DAY_MS);
    assert!(!egress::scope_job(&b.app, job, external_allowed()).await);
}

#[test]
fn the_background_setting_takes_two_words_only() {
    use hermes_diary_bridge::{parse_background_jobs, BackgroundJobsPolicy};
    for on in [None, Some(""), Some("proven")] {
        assert_eq!(parse_background_jobs(on), Ok(BackgroundJobsPolicy::Proven));
    }
    assert_eq!(
        parse_background_jobs(Some("block")),
        Ok(BackgroundJobsPolicy::Block)
    );
    for bad in ["1", "0", "allow", "Block", " block"] {
        assert!(parse_background_jobs(Some(bad)).is_err(), "{bad}");
    }
}
