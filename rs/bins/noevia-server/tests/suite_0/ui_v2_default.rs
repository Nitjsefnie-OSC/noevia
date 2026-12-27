//! PB29: `NOEVIA_UI_V2_DEFAULT` through the real HTTP front. Unset, empty or `0` the front serves the
//! classic client at `/` (today's behaviour, pinned here); `1` serves `ui-v2.html` for `/` and every
//! client place, answers the old classic-only paths with a 302 to `/`, and leaves real routes
//! alone; any other value refuses startup. A dead legacy upstream makes every proxied request
//! answer 502, which is how "went to Node" is seen here. Synthetic files only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use std::{collections::HashMap, net::SocketAddr, path::Path};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const CLASSIC: &str = "<!doctype html><title>classic</title>";
const V2: &str = "<!doctype html><title>v2</title>";
const ON: &[(&str, &str)] = &[("NOEVIA_UI_V2_DEFAULT", "1")];

struct Reply {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

fn write_dist(dir: &Path, with_v2: bool) {
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::create_dir_all(dir.join("v2-assets")).unwrap();
    std::fs::write(dir.join("index.html"), CLASSIC).unwrap();
    if with_v2 {
        std::fs::write(dir.join("ui-v2.html"), V2).unwrap();
    }
    std::fs::write(dir.join("assets/app-abc.js"), "console.log(1)").unwrap();
    std::fs::write(dir.join("v2-assets/app.js"), "console.log(2)").unwrap();
    std::fs::write(dir.join("version.json"), r#"{"version":"rel-1"}"#).unwrap();
    std::fs::write(
        dir.join("manifest.webmanifest"),
        r#"{"name":"noevia","start_url":"/"}"#,
    )
    .unwrap();
}

async fn start(dist: &Path, extra: &[(&str, &str)]) -> SocketAddr {
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_PORT", "1".to_string()),
        ("NOEVIA_WEB_DIST", dist.display().to_string()),
    ]);
    let data = dist.join(".data");
    std::fs::create_dir_all(&data).unwrap();
    env.insert("UI_DATA_DIR", data.display().to_string());
    for (k, v) in extra {
        env.insert(k, (*v).to_string());
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
    let app = App::new(config);
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

async fn get(addr: SocketAddr, method: &str, target: &str, extra: &[(&str, &str)]) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req =
        format!("{method} {target} HTTP/1.1\r\nHost: front.test\r\nConnection: close\r\n");
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        s.read_to_end(&mut bytes),
    )
    .await
    .unwrap()
    .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Reply {
        status,
        headers,
        body: body.to_string(),
    }
}

const NAV: &[(&str, &str)] = &[("sec-fetch-dest", "document")];

#[tokio::test]
async fn switch_unset_empty_or_zero_is_todays_behaviour() {
    for extra in [
        &[][..],
        &[("NOEVIA_UI_V2_DEFAULT", "")][..],
        &[("NOEVIA_UI_V2_DEFAULT", "0")][..],
    ] {
        let d = tempfile::tempdir().unwrap();
        write_dist(d.path(), true);
        let addr = start(d.path(), extra).await;
        for p in ["/", "/c/abc", "/settings/models", "/index.html"] {
            let r = get(addr, "GET", p, &[]).await;
            assert_eq!((r.status, r.body.as_str()), (200, CLASSIC), "{p}");
            assert_eq!(r.headers["cache-control"], "no-store", "{p}");
        }
        let r = get(addr, "GET", "/ui-v2.html", &[]).await;
        assert_eq!((r.status, r.body.as_str()), (200, V2));
        // Today the old paths are a plain 404, never a redirect.
        for p in ["/ui/v2", "/ui/classic", "/assets/missing.js"] {
            let r = get(addr, "GET", p, &[]).await;
            assert_eq!(r.status, 404, "{p}");
            assert!(!r.headers.contains_key("location"), "{p}");
        }
        let r = get(addr, "GET", "/nope", NAV).await;
        assert_eq!((r.status, r.body.as_str()), (404, CLASSIC));
        let r = get(addr, "GET", "/version.json", &[]).await;
        assert_eq!(r.headers["cache-control"], "no-store");
    }
}

#[tokio::test]
async fn switch_on_serves_v2_at_root_and_every_client_place() {
    let d = tempfile::tempdir().unwrap();
    write_dist(d.path(), true);
    let addr = start(d.path(), ON).await;
    for p in ["/", "/c/abc", "/settings/models", "/p/x/chats", "/chat"] {
        let r = get(addr, "GET", p, &[]).await;
        assert_eq!((r.status, r.body.as_str()), (200, V2), "{p}");
        assert_eq!(r.headers["cache-control"], "no-store", "{p}");
        assert_eq!(r.headers["content-type"], "text/html; charset=utf-8", "{p}");
    }
    let head = get(addr, "HEAD", "/", &[]).await;
    assert_eq!(head.status, 200);
    assert_eq!(head.headers["cache-control"], "no-store");
    assert!(head.body.is_empty());
    // An unknown page a browser navigates to: the v2 shell with a 404 (its own not-found page).
    let r = get(addr, "GET", "/nope", NAV).await;
    assert_eq!((r.status, r.body.as_str()), (404, V2));
    assert_eq!(r.headers["cache-control"], "no-store");
    // A script's fetch keeps the JSON 404.
    let r = get(addr, "GET", "/nope", &[]).await;
    assert_eq!(r.status, 404);
    assert_eq!(r.body, r#"{"error":"not found"}"#);
}

#[tokio::test]
async fn switch_on_ui_v2_html_keeps_returning_the_same_page() {
    let d = tempfile::tempdir().unwrap();
    write_dist(d.path(), true);
    let off = start(d.path(), &[]).await;
    let on = start(d.path(), ON).await;
    let before = get(off, "GET", "/ui-v2.html", &[]).await;
    let after = get(on, "GET", "/ui-v2.html", &[]).await;
    let root = get(on, "GET", "/", &[]).await;
    assert_eq!((after.status, after.body.as_str()), (200, V2));
    assert_eq!(after.headers["cache-control"], "no-store");
    assert_eq!(after.headers["etag"], before.headers["etag"]);
    assert_eq!(after.headers["etag"], root.headers["etag"]);
    let r = get(on, "GET", "/v2-assets/app.js", &[]).await;
    assert_eq!((r.status, r.body.as_str()), (200, "console.log(2)"));
}

/// How long a browser may keep each kind of file. Only a name made from the content is kept for good.
#[tokio::test]
async fn only_files_named_by_their_content_are_kept_for_good() {
    let d = tempfile::tempdir().unwrap();
    write_dist(d.path(), true);
    std::fs::create_dir_all(d.path().join("v2-assets/logo/planet")).unwrap();
    for f in [
        "v2-assets/v2-DQWTtMpP.js",
        "v2-assets/v2-boot-c611003436.js",
        "v2-assets/page-settings.js",
        "v2-assets/logo/planet/icon-180.png",
        "v2-assets/logo/planet/mark-BXvespbm.svg",
        "v2-boot.js",
    ] {
        std::fs::write(d.path().join(f), "x").unwrap();
    }
    let addr = start(d.path(), ON).await;
    let good = "public, max-age=31536000, immutable";
    for (p, want) in [
        ("/v2-assets/v2-DQWTtMpP.js", good),
        ("/v2-assets/v2-boot-c611003436.js", good),
        ("/v2-assets/page-settings.js", "no-cache"),
        ("/v2-assets/app.js", "no-cache"),
        ("/v2-assets/logo/planet/icon-180.png", "no-cache"),
        ("/v2-assets/logo/planet/mark-BXvespbm.svg", "no-cache"),
        ("/v2-boot.js", "no-cache"),
        ("/manifest.webmanifest", "no-cache"),
        ("/version.json", "no-store"),
        ("/ui-v2.html", "no-store"),
        ("/", "no-store"),
    ] {
        let r = get(addr, "GET", p, &[]).await;
        assert_eq!(
            (r.status, r.headers["cache-control"].as_str()),
            (200, want),
            "{p}"
        );
    }
    // A name that is not in the build is never kept: a release may still be on its way.
    let r = get(addr, "GET", "/v2-assets/v2-GoneGone.js", &[]).await;
    assert_eq!(r.status, 404);
    assert!(!r
        .headers
        .get("cache-control")
        .is_some_and(|c| c.contains("immutable")));
}

#[tokio::test]
async fn switch_on_old_classic_paths_redirect_to_root_with_302() {
    let d = tempfile::tempdir().unwrap();
    write_dist(d.path(), true);
    let addr = start(d.path(), ON).await;
    for p in [
        "/index.html",
        "/index.html/",
        "/ui/classic",
        "/ui/classic/",
        "/ui/classic/x",
        "/ui/v2",
        "/ui/v2/",
        "/ui/v2/chat",
        "/assets/missing-old-hash.js",
    ] {
        for method in ["GET", "HEAD"] {
            let r = get(addr, method, p, &[]).await;
            assert_eq!(r.status, 302, "{method} {p}");
            assert_eq!(r.headers["location"], "/", "{method} {p}");
            assert_eq!(r.headers["cache-control"], "no-store", "{method} {p}");
        }
    }
    // A classic file that is still in the build is still served (the removal commit deletes them).
    let r = get(addr, "GET", "/assets/app-abc.js", &[]).await;
    assert_eq!((r.status, r.body.as_str()), (200, "console.log(1)"));
}

#[tokio::test]
async fn switch_on_real_routes_are_never_shadowed_by_the_redirect() {
    let d = tempfile::tempdir().unwrap();
    write_dist(d.path(), true);
    let addr = start(d.path(), ON).await;
    // Node-owned paths still reach the (dead) upstream: 502, no redirect.
    for p in [
        "/api/qa-nobody-names-this",
        "/api/auth/qa",
        "/dav/x",
        "/remote.php/dav/x",
        "/.well-known/x",
    ] {
        let r = get(addr, "GET", p, &[("sec-fetch-dest", "document")]).await;
        assert!(
            r.status != 302 && !r.headers.contains_key("location"),
            "{p}: {}",
            r.status
        );
    }
    assert_eq!(
        get(addr, "GET", "/api/qa-nobody-names-this", &[])
            .await
            .status,
        502
    );
    // v2's own assets: a hit is served, a miss is the plain JSON 404.
    let r = get(addr, "GET", "/v2-assets/app.js", &[]).await;
    assert_eq!(r.status, 200);
    let r = get(addr, "GET", "/v2-assets/missing.js", &[]).await;
    assert_eq!(r.status, 404);
    assert!(!r.headers.contains_key("location"));
    // The manifest stays served and its start_url (/) now serves v2.
    let r = get(addr, "GET", "/manifest.webmanifest", &[]).await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains(r#""start_url":"/""#));
    assert_eq!(get(addr, "GET", "/", &[]).await.body, V2);
}

#[tokio::test]
async fn version_json_is_no_store_in_both_states() {
    for extra in [&[][..], ON] {
        let d = tempfile::tempdir().unwrap();
        write_dist(d.path(), true);
        let addr = start(d.path(), extra).await;
        let r = get(addr, "GET", "/version.json", &[]).await;
        assert_eq!(r.status, 200);
        assert_eq!(r.headers["cache-control"], "no-store");
        assert_eq!(r.headers["content-type"], "application/json");
        let r = get(addr, "HEAD", "/version.json", &[]).await;
        assert_eq!(r.headers["cache-control"], "no-store");
    }
}

#[tokio::test]
async fn switch_on_without_a_v2_shell_in_the_build_changes_nothing() {
    let d = tempfile::tempdir().unwrap();
    write_dist(d.path(), false);
    let addr = start(d.path(), ON).await;
    for p in ["/", "/c/abc", "/index.html"] {
        let r = get(addr, "GET", p, &[]).await;
        assert_eq!((r.status, r.body.as_str()), (200, CLASSIC), "{p}");
    }
    let r = get(addr, "GET", "/ui/v2", &[]).await;
    assert_eq!(r.status, 404);
}

#[test]
fn invalid_switch_value_refuses_startup_without_echoing_value() {
    let base: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", "/tmp".into()),
    ]);
    for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
        let mut env = base.clone();
        env.insert("NOEVIA_UI_V2_DEFAULT", bad.into());
        let err = Config::from_lookup(|k| env.get(k).cloned()).unwrap_err();
        assert!(err.contains("NOEVIA_UI_V2_DEFAULT"), "{bad:?}: {err}");
        assert!(!err.contains("secret-val"), "must not echo value: {err}");
    }
}
