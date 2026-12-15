//! The thin client against a synthetic loopback service. Synthetic fixtures only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use harness_client::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

type Handler = Arc<dyn Fn(&Seen) -> (u16, String) + Send + Sync>;

/// A one-thread HTTP/1.1 stub that records every request and answers through `handler`.
fn stub(handler: Handler) -> (SocketAddr, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log2 = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { break };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let end = loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(p);
                }
            };
            let Some(end) = end else { continue };
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let mut headers: HashMap<String, String> = HashMap::new();
            for l in head.lines().skip(1) {
                if let Some((k, v)) = l.split_once(':') {
                    headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                }
            }
            let len: usize = headers
                .get("content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            while buf.len() < end + 4 + len {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let mut first = head.lines().next().unwrap_or("").split(' ');
            let seen = Seen {
                method: first.next().unwrap_or("").to_string(),
                path: first.next().unwrap_or("").to_string(),
                auth: headers.get("authorization").cloned(),
                body: String::from_utf8_lossy(&buf[(end + 4).min(buf.len())..]).to_string(),
            };
            let (status, body) = handler(&seen);
            log2.lock().unwrap().push(seen);
            let resp = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    (addr, log)
}

fn cfg(addr: SocketAddr, token: Option<&str>) -> HarnessConfig {
    HarnessConfig {
        enabled: true,
        url: format!("http://{addr}"),
        token: token.map(String::from),
    }
}

fn ok_health() -> Handler {
    Arc::new(|s: &Seen| {
        match s.path.as_str() {
        "/v1/health" => (
            200,
            json!({ "ok": true, "service": "noevia-harness-objective", "api_version": { "major": API_MAJOR, "minor": 0 } })
                .to_string(),
        ),
        _ => (404, json!({ "error": { "code": "not_found", "message": "no such route" } }).to_string()),
    }
    })
}

#[test]
fn the_switch_is_off_unless_one_of_the_documented_values() {
    let off = |v: Option<&str>| {
        let v = v.map(String::from);
        HarnessConfig::from_lookup(move |k| if k == SWITCH_ENV { v.clone() } else { None }).enabled
    };
    assert!(!off(None));
    for v in ["", "0", "false", "off", "no", "2", "enabled"] {
        assert!(!off(Some(v)), "{v:?}");
    }
    for v in ["1", "true", "TRUE", " on ", "yes"] {
        assert!(off(Some(v)), "{v:?}");
    }
    let c = HarnessConfig::default();
    assert!(!c.enabled);
    assert_eq!(c.url, DEFAULT_URL);
    let c = HarnessConfig::from_lookup(|k| match k {
        URL_ENV => Some(" http://127.0.0.1:9 ".into()),
        TOKEN_ENV => Some("  ".into()),
        _ => None,
    });
    assert_eq!(c.url, "http://127.0.0.1:9");
    assert_eq!(c.token, None, "a blank token is no token");
}

#[test]
fn the_token_never_appears_in_debug_output() {
    let c = HarnessConfig {
        enabled: true,
        url: DEFAULT_URL.into(),
        token: Some("token-synthetic".into()),
    };
    assert!(!format!("{c:?}").contains("token-synthetic"));
}

#[tokio::test]
async fn off_is_the_synthetic_default_and_sends_nothing() {
    // the switch is off: even a wrong or remote address is never looked at
    let c = HarnessClient::new(&HarnessConfig {
        enabled: false,
        url: "http://192.0.2.1:1".into(),
        token: Some("t".into()),
    })
    .unwrap();
    assert!(!c.is_remote());
    let h = c.health().await.unwrap();
    assert_eq!(h["service"], "synthetic");
    assert_eq!(h["api_version"]["major"], API_MAJOR);
    let d = c.drivers().await.unwrap();
    assert_eq!(d["drivers"][0]["enabled"], false);
    assert_eq!(d["drivers"][0]["caps"]["max_depth"], 0);
    assert_eq!(
        c.list_objectives().await.unwrap(),
        json!({ "objective_ids": [] })
    );
    // everything that would change something is refused, not faked
    assert_eq!(c.start(&json!({})).await, Err(ClientError::Disabled));
    assert_eq!(c.observe("obj-1").await, Err(ClientError::Disabled));
    assert_eq!(c.pause("obj-1", "x").await, Err(ClientError::Disabled));
    assert_eq!(c.resume("obj-1").await, Err(ClientError::Disabled));
    assert_eq!(c.cancel("obj-1").await, Err(ClientError::Disabled));
    assert_eq!(
        c.takeover("obj-1", "d", "r").await,
        Err(ClientError::Disabled)
    );
    assert_eq!(c.drive("obj-1", "d", 1).await, Err(ClientError::Disabled));
    assert_eq!(
        c.decide_approval("obj-1", "p", true, "g").await,
        Err(ClientError::Disabled)
    );
    assert_eq!(
        c.set_driver_enabled("d", true).await,
        Err(ClientError::Disabled)
    );
}

#[tokio::test]
async fn only_loopback_http_addresses_are_accepted() {
    for url in [
        "http://192.0.2.1:7421",
        "http://example.invalid",
        "https://127.0.0.1:7421",
        "http://user:pw@127.0.0.1:7421",
        "ftp://127.0.0.1",
        "http://[2001:db8::1]:7421",
    ] {
        let r = HarnessClient::new(&HarnessConfig {
            enabled: true,
            url: url.into(),
            token: None,
        });
        assert_eq!(r.err(), Some(ClientError::NotLoopback), "{url}");
    }
    for url in [
        "http://127.0.0.1:7421",
        "http://localhost:7421",
        "http://[::1]:7421",
        "http://127.9.9.9",
    ] {
        assert!(
            HarnessClient::new(&HarnessConfig {
                enabled: true,
                url: url.into(),
                token: None
            })
            .is_ok(),
            "{url}"
        );
    }
    let r = HarnessClient::new(&HarnessConfig {
        enabled: true,
        url: "not a url".into(),
        token: None,
    });
    assert_eq!(r.err(), Some(ClientError::BadUrl));
}

#[tokio::test]
async fn calls_map_to_the_contract_routes_with_the_bearer_token() {
    let (addr, log) = stub(Arc::new(|s: &Seen| {
        if s.path == "/v1/health" {
            return (
                200,
                json!({ "ok": true, "service": "x", "api_version": { "major": API_MAJOR, "minor": 0 } }).to_string(),
            );
        }
        (200, json!({ "echo": s.path.clone() }).to_string())
    }));
    let c = HarnessClient::new(&cfg(addr, Some("token-synthetic"))).unwrap();
    assert!(c.is_remote());
    c.health().await.unwrap();
    c.drivers().await.unwrap();
    c.set_driver_enabled("fake-a", false).await.unwrap();
    c.set_driver_enabled("fake-a", true).await.unwrap();
    c.list_objectives().await.unwrap();
    c.start(&json!({ "objective_id": "obj-1" })).await.unwrap();
    c.observe("obj-1").await.unwrap();
    c.pause("obj-1", "owner looking").await.unwrap();
    c.resume("obj-1").await.unwrap();
    c.cancel("obj-1").await.unwrap();
    c.takeover("obj-1", "fake-b", "stall").await.unwrap();
    c.drive("obj-1", "fake-a", 5).await.unwrap();
    c.decide_approval("obj-1", "prompt-1", true, "grant-1")
        .await
        .unwrap();
    c.decide_approval("obj-1", "prompt-1", false, "grant-2")
        .await
        .unwrap();

    let seen = log.lock().unwrap().clone();
    let row = |i: usize| (seen[i].method.as_str(), seen[i].path.as_str());
    assert_eq!(row(0), ("GET", "/v1/health"));
    assert_eq!(row(1), ("GET", "/v1/drivers"));
    assert_eq!(row(2), ("POST", "/v1/drivers/fake-a/disable"));
    assert_eq!(row(3), ("POST", "/v1/drivers/fake-a/enable"));
    assert_eq!(row(4), ("GET", "/v1/objectives"));
    assert_eq!(row(5), ("POST", "/v1/objectives"));
    assert_eq!(row(6), ("GET", "/v1/objectives/obj-1"));
    assert_eq!(row(7), ("POST", "/v1/objectives/obj-1/pause"));
    assert_eq!(row(8), ("POST", "/v1/objectives/obj-1/resume"));
    assert_eq!(row(9), ("POST", "/v1/objectives/obj-1/cancel"));
    assert_eq!(row(10), ("POST", "/v1/objectives/obj-1/takeover"));
    assert_eq!(row(11), ("POST", "/v1/objectives/obj-1/drive"));
    assert_eq!(
        row(12),
        ("POST", "/v1/objectives/obj-1/approvals/prompt-1/decide")
    );
    for s in &seen {
        assert_eq!(
            s.auth.as_deref(),
            Some("Bearer token-synthetic"),
            "{}",
            s.path
        );
    }
    let body = |i: usize| serde_json::from_str::<Value>(&seen[i].body).unwrap();
    assert_eq!(body(7), json!({ "reason": "owner looking" }));
    assert_eq!(
        body(10),
        json!({ "to_driver": "fake-b", "reason": "stall" })
    );
    assert_eq!(body(11), json!({ "driver": "fake-a", "max_ticks": 5 }));
    assert_eq!(
        body(12),
        json!({ "decision": "allow_once", "grant_ref": "grant-1" })
    );
    assert_eq!(
        body(13),
        json!({ "decision": "deny", "grant_ref": "grant-2" })
    );
    assert_eq!(body(5), json!({ "objective_id": "obj-1" }));
}

#[tokio::test]
async fn no_token_means_no_authorization_header() {
    let (addr, log) = stub(ok_health());
    let c = HarnessClient::new(&cfg(addr, None)).unwrap();
    c.health().await.unwrap();
    assert_eq!(log.lock().unwrap()[0].auth, None);
}

#[tokio::test]
async fn ids_that_could_change_the_path_are_refused_before_sending() {
    let (addr, log) = stub(ok_health());
    let c = HarnessClient::new(&cfg(addr, None)).unwrap();
    for bad in [
        "",
        "a/b",
        "a b",
        "a?x=1",
        "a#b",
        "%2e%2e",
        "a\nb",
        &"x".repeat(129),
    ] {
        assert_eq!(c.observe(bad).await, Err(ClientError::BadId), "{bad:?}");
        assert_eq!(
            c.decide_approval("obj-1", bad, true, "g").await,
            Err(ClientError::BadId),
            "{bad:?}"
        );
        assert_eq!(
            c.set_driver_enabled(bad, true).await,
            Err(ClientError::BadId),
            "{bad:?}"
        );
    }
    assert!(log.lock().unwrap().is_empty(), "nothing was sent");
}

#[tokio::test]
async fn service_errors_keep_their_code_and_nothing_else() {
    let (addr, _) = stub(Arc::new(|_: &Seen| {
        (
            409,
            json!({ "error": { "code": "invalid_state", "message": "objective is finished" } })
                .to_string(),
        )
    }));
    let c = HarnessClient::new(&cfg(addr, Some("token-synthetic"))).unwrap();
    let e = c.cancel("obj-1").await.unwrap_err();
    assert_eq!(
        e,
        ClientError::Status {
            status: 409,
            code: "invalid_state".into(),
            message: "objective is finished".into()
        }
    );
    assert!(!e.to_string().contains("token-synthetic"));
}

#[tokio::test]
async fn a_service_on_another_major_version_is_refused() {
    let (addr, _) = stub(Arc::new(|_: &Seen| {
        (
            200,
            json!({ "ok": true, "api_version": { "major": API_MAJOR + 1, "minor": 0 } })
                .to_string(),
        )
    }));
    let c = HarnessClient::new(&cfg(addr, None)).unwrap();
    assert_eq!(
        c.health().await,
        Err(ClientError::BadVersion(API_MAJOR + 1))
    );
    let (addr, _) = stub(Arc::new(|_: &Seen| {
        (200, json!({ "ok": true }).to_string())
    }));
    let c = HarnessClient::new(&cfg(addr, None)).unwrap();
    assert!(
        matches!(c.health().await, Err(ClientError::BadVersion(_))),
        "no version is not a match"
    );
}

#[tokio::test]
async fn unreachable_oversized_and_non_json_replies_are_errors() {
    // nothing listens here
    let dead = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let c = HarnessClient::new(&cfg(dead, Some("token-synthetic"))).unwrap();
    let e = c.drivers().await.unwrap_err();
    assert!(matches!(e, ClientError::Transport(_)));
    assert!(
        !e.to_string().contains("127.0.0.1"),
        "the address is not echoed: {e}"
    );
    assert!(!e.to_string().contains("token-synthetic"));

    let big = "a".repeat(MAX_REPLY_BYTES + 10);
    let (addr, _) = stub(Arc::new(move |_: &Seen| {
        (200, format!("{{\"x\":\"{big}\"}}"))
    }));
    let c = HarnessClient::new(&cfg(addr, None)).unwrap();
    assert_eq!(c.drivers().await, Err(ClientError::TooLarge));

    let (addr, _) = stub(Arc::new(|_: &Seen| (200, "<html>nope</html>".to_string())));
    let c = HarnessClient::new(&cfg(addr, None)).unwrap();
    assert!(matches!(c.drivers().await, Err(ClientError::Transport(_))));
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let (target, target_log) = stub(ok_health());
    // a raw server that answers 302 to the other stub
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let raddr = l.local_addr().unwrap();
    let to = target;
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let mut b = [0u8; 2048];
            let _ = s.read(&mut b);
            let r = format!("HTTP/1.1 302 Found\r\nlocation: http://{to}/v1/health\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}");
            let _ = s.write_all(r.as_bytes());
        }
    });
    let c = HarnessClient::new(&cfg(raddr, Some("token-synthetic"))).unwrap();
    let e = c.drivers().await.unwrap_err();
    assert!(
        matches!(e, ClientError::Status { status: 302, .. }),
        "{e:?}"
    );
    assert!(
        target_log.lock().unwrap().is_empty(),
        "the redirect target was never contacted"
    );
}

#[test]
fn the_contract_copy_matches_its_pinned_hashes() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts");
    let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    let mut listed = 0;
    for (name, text, pinned) in CONTRACT_FILES {
        let hex: String = Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            &hex, pinned,
            "{name}: embedded copy differs from the pinned hash"
        );
        assert_eq!(
            &std::fs::read_to_string(dir.join(name)).unwrap(),
            text,
            "{name}"
        );
        assert!(
            sums.contains(&format!("{hex}  {name}")),
            "{name} is not listed in SHA256SUMS"
        );
        let v: Value = serde_json::from_str(text).unwrap();
        assert!(v["$id"].as_str().unwrap().ends_with(name));
        listed += 1;
    }
    assert_eq!(
        sums.lines().count(),
        listed,
        "SHA256SUMS lists exactly the copied files"
    );
}

#[test]
fn the_contract_major_matches_the_client() {
    let (_, text, _) = CONTRACT_FILES
        .iter()
        .find(|(n, _, _)| *n == "objective-service.schema.json")
        .unwrap();
    let v: Value = serde_json::from_str(text).unwrap();
    assert!(v["$defs"]["health_response"]["properties"]["api_version"].is_object());
    assert!(v["$defs"]["takeover_request"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "to_driver"));
    assert!(v["$defs"]["decide_request"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "grant_ref"));
    assert!(v["$defs"]["drive_request"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "max_ticks"));
    assert!(v["$defs"]["reason_request"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "reason"));
}
