//! The contract the web client reads, over real HTTP.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use sandbox_keeper::{serve, Keeper};
use sandbox_vault::{Outcome, Tester, Vault};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "synthetic-keeper-token-0123456789abcdef";

struct Passes;
impl Tester for Passes {
    fn run(&self, _: &Path, _: &str) -> Outcome {
        Outcome::Pass
    }
}

async fn call(addr: SocketAddr, token: &str, method: &str, path: &str, body: &str) -> (u16, Value) {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: k\r\nauthorization: Bearer {token}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    sock.read_to_string(&mut out).await.unwrap();
    let status = out.split(' ').nth(1).unwrap().parse().unwrap();
    let body = out.split_once("\r\n\r\n").unwrap().1;
    (status, serde_json::from_str(body).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_missions_contract_end_to_end() {
    let dir = std::env::temp_dir().join(format!("keeper-api-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("tools/disk-report")).unwrap();
    let open = || {
        Vault::open(
            dir.join("tools"),
            dir.join("vault"),
            "Hermes",
            Box::new(Passes),
        )
        .unwrap()
    };
    let keeper = Arc::new(Keeper::new(open(), open(), TOKEN.to_owned()));
    for (text, why) in [("one", "First version"), ("two", "Show GB")] {
        fs::write(dir.join("tools/disk-report/a.txt"), text).unwrap();
        fs::write(dir.join("tools/disk-report/selftest.sh"), "true").unwrap();
        fs::write(dir.join("tools/disk-report/.reason"), why).unwrap();
        keeper.pass();
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, Arc::clone(&keeper)));

    for bad in ["", "wrong", &TOKEN[..31]] {
        let (status, _) = call(addr, bad, "GET", "/api/missions/tools", "").await;
        assert_eq!(status, 401, "{bad:?}");
    }
    let get = |path: String| async move { call(addr, TOKEN, "GET", &path, "").await };

    let (status, letters) = get("/api/missions/letters?limit=30".into()).await;
    assert_eq!(status, 200);
    assert_eq!(letters["letters"][0]["verb"], "changed");
    assert_eq!(letters["letters"][1]["verb"], "built");
    assert_eq!(letters["next"], Value::Null);
    assert!(letters["letters"][0].get("run").is_none());
    let id = letters["letters"][0]["id"].as_str().unwrap().to_owned();
    let (status, one) = get(format!("/api/missions/letters/{id}")).await;
    assert_eq!((status, &one), (200, &letters["letters"][0]));
    let (_, page) = get("/api/missions/letters?limit=1".into()).await;
    let cursor = page["next"].as_str().unwrap().to_owned();
    let (_, rest) = get(format!("/api/missions/letters?limit=30&cursor={cursor}")).await;
    assert_eq!(
        rest["letters"],
        Value::Array(vec![letters["letters"][1].clone()])
    );
    let (status, bad) = get("/api/missions/letters?cursor=nope".into()).await;
    assert_eq!((status, bad["code"].as_str()), (400, Some("bad_request")));

    let (_, tools) = get("/api/missions/tools".into()).await;
    let tool = &tools["tools"][0];
    assert_eq!(tool["name"], "disk-report");
    assert_eq!(tool["agent"], "Hermes");
    assert_eq!(tool["lastGood"], tool["head"]);
    assert!(tool["updatedAt"].as_u64().unwrap() > 0);

    let (_, history) = get("/api/missions/tools/disk-report/commits?limit=30".into()).await;
    let head = history["head"].as_str().unwrap().to_owned();
    assert_eq!(head.len(), 40);
    assert_eq!(history["commits"][0]["test"], "pass");
    assert_eq!(history["commits"][0]["revertable"], true);
    assert_eq!(history["commits"][1]["revertable"], false);
    assert_eq!(history["next"], Value::Null);
    assert_eq!(history["commits"][0]["revertedBy"], Value::Null);

    let (_, diff) = get(format!("/api/missions/tools/disk-report/commits/{head}")).await;
    assert_eq!(diff["sha"], head.as_str());
    assert_eq!(diff["files"][0]["path"], "a.txt");
    assert_eq!(diff["files"][0]["status"], "modified");

    let body = |sha: &str, head: &str, key: &str| {
        format!(r#"{{"sha":"{sha}","expectHead":"{head}","key":"{key}"}}"#)
    };
    let path = "/api/missions/tools/disk-report/revert";
    let revert = body(&head, &head, "key-0001");
    let (status, done) = call(addr, TOKEN, "POST", path, &revert).await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["head"], done["revertSha"]);
    assert_eq!(
        fs::read_to_string(dir.join("tools/disk-report/a.txt")).unwrap(),
        "one"
    );
    let (status, again) = call(addr, TOKEN, "POST", path, &revert).await;
    assert_eq!((status, &again), (200, &done), "same key, same answer");
    let now = done["head"].as_str().unwrap();
    let first = history["commits"][1]["sha"].as_str().unwrap();
    for (sent, status, code) in [
        (body(&head, now, "key-0002"), 409, "already_reverted"),
        (body(first, now, "key-0003"), 409, "not_revertable"),
        (body(now, &head, "key-0004"), 409, "head_moved"),
        (body(now, now, "key-0001"), 400, "key_reused"),
        (r#"{"sha":"HEAD"}"#.to_owned(), 400, "bad_request"),
        (body(now, now, "has space"), 400, "bad_request"),
    ] {
        let (got, answer) = call(addr, TOKEN, "POST", path, &sent).await;
        assert_eq!(
            (got, answer["code"].as_str()),
            (status, Some(code)),
            "{sent}"
        );
        assert!(answer["error"].as_str().unwrap().ends_with('.'), "{answer}");
    }
    let (_, history) = get("/api/missions/tools/disk-report/commits?limit=30".into()).await;
    assert_eq!(history["commits"][1]["revertedBy"], done["revertSha"]);
    for missing in [
        "/api/missions/tools/nope/commits",
        "/api/missions/tools/..%2Fdisk-report/commits",
        "/api/missions/other",
    ] {
        assert_eq!(get(missing.into()).await.0, 404, "{missing}");
    }
    // Every response carries x-keeper-now-ms for receiver-side clock-skew handling.
    let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/missions/letters?limit=1 HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {TOKEN}\r\nconnection: close\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await.unwrap();
    let mut raw = String::new();
    sock.read_to_string(&mut raw).await.unwrap();
    let has_clock = raw
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("x-keeper-now-ms").then(|| v.trim())
        })
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|ms| ms > 0);
    assert!(
        has_clock,
        "missing or invalid x-keeper-now-ms header: {raw}"
    );

    let _ = fs::remove_dir_all(&dir);
}
