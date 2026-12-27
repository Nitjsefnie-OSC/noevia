#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use diary_answer::model::{clean_gate_class, clean_gate_token, Client, Config};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

type Hits = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

async fn spawn_capture(redirect_to: Option<String>) -> (String, Hits) {
    let hits: Hits = Arc::default();
    let h = hits.clone();
    let app = Router::new().route(
        "/v1/{*path}",
        post(move |req: Request| {
            let h = h.clone();
            let redirect_to = redirect_to.clone();
            async move {
                let path = req.uri().path().to_owned();
                let headers = req
                    .headers()
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.as_str().to_ascii_lowercase(),
                            v.to_str().unwrap_or("").to_owned(),
                        )
                    })
                    .collect();
                let _ = to_bytes(req.into_body(), 1024 * 1024).await;
                h.lock().unwrap().push((path.clone(), headers));
                if let Some(loc) = redirect_to {
                    return Response::builder()
                        .status(StatusCode::TEMPORARY_REDIRECT)
                        .header(header::LOCATION, loc)
                        .body(axum::body::Body::empty())
                        .unwrap();
                }
                let body = if path.ends_with("/embeddings") {
                    r#"{"data":[{"index":0,"embedding":[0.1,0.2]}]}"#
                } else {
                    r#"{"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}]}"#
                };
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    body,
                )
                    .into_response()
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), hits)
}

fn hdr<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

#[test]
fn clean_helpers_validate_token_and_class_without_exposing_secret() {
    assert_eq!(
        clean_gate_token("  synthetic-tok-01  ")
            .as_deref()
            .map(String::as_str),
        Some("synthetic-tok-01")
    );
    assert!(clean_gate_token("").is_none());
    assert!(clean_gate_token("   ").is_none());
    assert!(clean_gate_token("has space").is_none());
    assert!(clean_gate_token("has\r\nnewline").is_none());
    assert_eq!(clean_gate_class(""), "background");
    assert_eq!(clean_gate_class("AGENT"), "agent");
    assert_eq!(clean_gate_class("user"), "user");
    assert_eq!(clean_gate_class("unknown"), "background");

    let cfg = Config {
        api_key: "secret-api-key-canary".into(),
        gate_lane_token: Some(Zeroizing::new("secret-lane-tok-canary".into())),
        gate_class: "agent".into(),
        ..Config::default()
    };
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains("secret-lane-tok-canary"), "{dbg}");
    assert!(!dbg.contains("secret-api-key-canary"), "{dbg}");
    assert!(dbg.contains("gate_lane_token_set: true"), "{dbg}");
}

#[tokio::test]
async fn sends_lane_token_on_chat_and_shared_embed_and_omits_on_separate_embed_or_unset() {
    let (gate_url, gate_hits) = spawn_capture(None).await;
    let (embed_url, embed_hits) = spawn_capture(None).await;
    let tok = "synthetic-rust-diary-lane-token";

    // Shared engine: both chat and embed receive class + lane token, never admin.
    let shared = Client::new(Config {
        base_url: gate_url.clone(),
        chat_model: "m".into(),
        embed_model: "e".into(),
        timeout_s: 5.0,
        max_retries: 1,
        retry_backoff_s: 0.0,
        gate_lane_token: Some(Zeroizing::new(tok.into())),
        gate_class: "background".into(),
        ..Config::default()
    })
    .unwrap();
    let msgs = serde_json::json!([{"role": "user", "content": "hi"}]);
    assert!(shared.chat(&msgs, 0.0, None, None, None).await.is_ok());
    assert_eq!(
        shared.embed(&["entry".into()], None).await.unwrap(),
        vec![vec![0.1, 0.2]]
    );

    // Separate embeddings server: never receives lane token.
    let separate = Client::new(Config {
        base_url: gate_url.clone(),
        embed_base_url: embed_url,
        chat_model: "m".into(),
        embed_model: "e".into(),
        timeout_s: 5.0,
        max_retries: 1,
        retry_backoff_s: 0.0,
        gate_lane_token: Some(Zeroizing::new(tok.into())),
        gate_class: "agent".into(),
        ..Config::default()
    })
    .unwrap();
    assert!(separate.embed(&["entry".into()], None).await.is_ok());

    // Unset token: omits both headers.
    let unset = Client::new(Config {
        base_url: gate_url,
        chat_model: "m".into(),
        embed_model: "e".into(),
        timeout_s: 5.0,
        max_retries: 1,
        retry_backoff_s: 0.0,
        ..Config::default()
    })
    .unwrap();
    assert!(unset.chat(&msgs, 0.0, None, None, None).await.is_ok());

    let gh = gate_hits.lock().unwrap();
    assert_eq!(gh.len(), 3);
    for idx in [0, 1] {
        assert_eq!(hdr(&gh[idx].1, "x-noevia-class"), Some("background"));
        assert_eq!(hdr(&gh[idx].1, "x-noevia-class-token"), Some(tok));
        assert_eq!(hdr(&gh[idx].1, "x-noevia-gate-admin"), None);
    }
    assert_eq!(hdr(&gh[2].1, "x-noevia-class"), None);
    assert_eq!(hdr(&gh[2].1, "x-noevia-class-token"), None);
    assert_eq!(hdr(&gh[2].1, "x-noevia-gate-admin"), None);

    let eh = embed_hits.lock().unwrap();
    assert_eq!(eh.len(), 1);
    assert_eq!(hdr(&eh[0].1, "x-noevia-class"), None);
    assert_eq!(hdr(&eh[0].1, "x-noevia-class-token"), None);
}

#[tokio::test]
async fn stops_cross_origin_redirect_when_lane_token_is_set() {
    let (sink_url, sink_hits) = spawn_capture(None).await;
    let (redir_url, redir_hits) = spawn_capture(Some(format!("{sink_url}/chat/completions"))).await;
    let tok = "synthetic-rust-redirect-secret";

    let client = Client::new(Config {
        base_url: redir_url,
        chat_model: "m".into(),
        timeout_s: 5.0,
        max_retries: 1,
        retry_backoff_s: 0.0,
        gate_lane_token: Some(Zeroizing::new(tok.into())),
        gate_class: "background".into(),
        ..Config::default()
    })
    .unwrap();
    let msgs = serde_json::json!([{"role": "user", "content": "hi"}]);
    let _ = client.chat(&msgs, 0.0, None, None, None).await;

    assert_eq!(
        hdr(&redir_hits.lock().unwrap()[0].1, "x-noevia-class-token"),
        Some(tok)
    );
    assert!(
        sink_hits.lock().unwrap().is_empty(),
        "cross-origin redirect must never be followed with a lane token"
    );
}

/// In a person's lane only a search goes as theirs; the index's own vectors stay in the background.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_search_embeds_in_the_persons_lane() {
    for (class, query, document) in [
        ("user", "user", "background"),
        ("agent", "agent", "agent"),
        ("background", "background", "background"),
    ] {
        let (url, hits) = spawn_capture(None).await;
        let target = diary_retrieval::Target::new(None, "e", "nomic-v1");
        let engine = Config {
            base_url: url,
            gate_lane_token: Some(Zeroizing::new("synthetic-tok-01".into())),
            gate_class: class.into(),
            max_retries: 1,
            ..Config::default()
        };
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let e = diary_answer::embedder::HttpEmbedder::fixed(engine, target.clone(), handle);
            for kind in ["query", "document", "query"] {
                e.embed_kind(&target, &["made up".into()], kind).unwrap();
            }
        })
        .await
        .unwrap();
        let got: Vec<_> = hits
            .lock()
            .unwrap()
            .iter()
            .map(|(_, h)| hdr(h, "x-noevia-class").unwrap().to_owned())
            .collect();
        assert_eq!(got, [query, document, query], "{class}");
    }
}
