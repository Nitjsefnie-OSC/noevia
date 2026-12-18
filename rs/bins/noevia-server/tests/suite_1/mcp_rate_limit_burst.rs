//! #4013: parallel calls to one tool server that are all refused with a 429 count as one strike, and a
//! call that started before the refusal does not end the back-off. Synthetic server, no network.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use js_json::JValue;
use noevia_server::mcp_call::{execute, Backend, Credential, Failed, Request, Session};
use noevia_server::mcp_discovery_actor::ServerSpec;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use tokio::sync::{Barrier, Notify};
use tool_rate_limit::{RateLimit, BASE_MS};

const LIMITED: &str = r#"{"content":[{"type":"text","text":"Request failed with status code 429: rate limit exceeded"}],"isError":true}"#;
const OK: &str = r#"{"content":[{"type":"text","text":"synthetic result"}]}"#;

#[derive(PartialEq)]
enum Hold {
    /// The first four calls answer only once all four are in flight.
    FourTogether,
    /// The first call succeeds, but only once released.
    FirstSucceedsLate,
}

struct Provider {
    hold: Hold,
    /// Answer with a tool error instead of HTTP 429.
    tool_error: bool,
    now: AtomicU64,
    calls: AtomicUsize,
    together: Barrier,
    release: Notify,
}

impl Provider {
    fn new(hold: Hold, tool_error: bool) -> Self {
        Self {
            hold,
            tool_error,
            now: AtomicU64::new(1_700_000_000_000),
            calls: AtomicUsize::new(0),
            together: Barrier::new(4),
            release: Notify::new(),
        }
    }
}

impl Backend for Provider {
    fn now_ms(&self) -> f64 {
        self.now.load(Ordering::SeqCst) as f64
    }
    async fn servers(&self) -> Vec<ServerSpec> {
        vec![ServerSpec {
            id: "synthetic-search".to_owned(),
            url: "http://127.0.0.1:9/search".to_owned(),
            auth: "none".to_owned(),
            directory: false,
            title: None,
            added_by: None,
            token_env: None,
        }]
    }
    async fn key_headers(&self, _: &str, _: &str) -> Credential<Vec<(String, String)>> {
        Credential::Absent
    }
    async fn oauth_session(&self, _: &str, _: &str, _: Option<&str>) -> Credential<Session> {
        Credential::Absent
    }
    async fn reject(&self, _: &str, _: &str, _: &str) {}
    async fn directory_headers(&self, _: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn static_token(&self, _: &str) -> Option<String> {
        None
    }
    fn internal_token(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Option<String> {
        None
    }
    async fn url_public(&self, _: &str) -> bool {
        true
    }
    async fn call(
        &self,
        _: &ServerSpec,
        _: &[(String, String)],
        _: &str,
        _: &JValue,
    ) -> Result<JValue, Failed> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.hold == Hold::FourTogether && n <= 4 {
            self.together.wait().await;
        }
        if self.hold == Hold::FirstSucceedsLate && n == 1 {
            self.release.notified().await;
            return Ok(js_json::parse(OK).unwrap());
        }
        if self.tool_error {
            return Ok(js_json::parse(LIMITED).unwrap());
        }
        Err(Failed {
            http_status: Some(429),
            retry_after: None,
            message: "slow down".to_owned(),
        })
    }
}

fn request() -> Request {
    Request {
        user: "qa-user".into(),
        workspace_user: Some("qa-user".into()),
        server: "synthetic-search".into(),
        name: "qa_mcp_search".into(),
        arguments: js_json::parse(r#"{"query":"q"}"#).unwrap(),
        project: None,
        edit_target: None,
        write: false,
        nextcloud: None,
        write_fence: None,
        local_turn: None,
        time_zone: None,
    }
}

#[tokio::test]
async fn a_burst_of_overlapping_429s_is_one_strike() {
    for tool_error in [false, true] {
        let provider = Provider::new(Hold::FourTogether, tool_error);
        let limits = Mutex::new(RateLimit::default());
        let req = request();
        let (a, b, c, d) = tokio::join!(
            execute(&provider, &limits, &req),
            execute(&provider, &limits, &req),
            execute(&provider, &limits, &req),
            execute(&provider, &limits, &req),
        );
        for answer in [a, b, c, d] {
            assert!(
                answer.text.contains("wait about 15 s"),
                "{tool_error}: {}",
                answer.text
            );
        }
        provider.now.fetch_add(BASE_MS as u64 + 1, Ordering::SeqCst);
        execute(&provider, &limits, &req).await;
        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            5,
            "{tool_error}: the next call goes out after one backoff"
        );
    }
}

#[tokio::test]
async fn a_success_that_started_before_the_429_keeps_the_back_off() {
    for tool_error in [false, true] {
        let provider = Provider::new(Hold::FirstSucceedsLate, tool_error);
        let limits = Mutex::new(RateLimit::default());
        let req = request();
        let rest = async {
            while provider.calls.load(Ordering::SeqCst) < 1 {
                tokio::task::yield_now().await;
            }
            let limited = execute(&provider, &limits, &req).await;
            provider.release.notify_one();
            limited
        };
        let (first, second) = tokio::join!(execute(&provider, &limits, &req), rest);
        assert!(first.text.contains("synthetic result"), "{}", first.text);
        assert!(second.text.contains("rate limited"), "{}", second.text);

        let third = execute(&provider, &limits, &req).await;
        assert!(third.text.contains("was not called"), "{}", third.text);
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    }
}
