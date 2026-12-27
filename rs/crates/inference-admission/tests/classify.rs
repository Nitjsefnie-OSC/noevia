//! Request classification, including hostile input (sbstndalton/noevia#2115).
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use inference_admission::{classify, Class, Refusal};

fn model(m: &str, explicit_load: bool) -> Class {
    Class::Model {
        model: m.into(),
        explicit_load,
        autoload: true,
    }
}

/// A request on `m` that asks the router not to load it.
fn without_autoload(m: &str) -> Class {
    Class::Model {
        model: m.into(),
        explicit_load: false,
        autoload: false,
    }
}

#[test]
fn reads_that_cannot_load_pass_through() {
    for (path, query) in [
        ("/models", None),
        ("/v1/models", None),
        ("/health", None),
        ("/props", Some("model=route-code&autoload=false")),
        ("/metrics", Some("model=route-code&autoload=false")),
        ("/props", Some("model=route-code&autoload=no")),
        ("/props", None),
        ("/metrics", None),
        ("/models/sse", None),
        // An empty reload value is no reload for the router.
        ("/models", Some("reload=")),
    ] {
        assert_eq!(
            classify("GET", path, query, None),
            Class::Passthrough,
            "{path}?{query:?}"
        );
        assert_eq!(
            classify("HEAD", path, query, None),
            Class::Passthrough,
            "HEAD {path}?{query:?}"
        );
    }
    assert_eq!(
        classify("POST", "/models", None, Some(br#"{"model":"org/repo:Q4"}"#)),
        Class::Download {
            model: "org/repo:Q4".into()
        }
    );
    assert_eq!(
        classify(
            "POST",
            "/models",
            None,
            Some(br#"{"model":"org.1/model-2_gguf"}"#)
        ),
        Class::Download {
            model: "org.1/model-2_gguf".into()
        }
    );
    let over_256 = format!(r#"{{"model":"a/{}"}}"#, "b".repeat(255));
    for bad_download in [
        r#"{"model":"https://evil.example/model.gguf"}"#.as_bytes(),
        r#"{"model":"../x"}"#.as_bytes(),
        r#"{"model":"owner/../x"}"#.as_bytes(),
        r#"{"model":"owner/.."}"#.as_bytes(),
        r#"{"model":"-a/b"}"#.as_bytes(),
        r#"{"model":"a./b"}"#.as_bytes(),
        r#"{"model":"a/b-"}"#.as_bytes(),
        r#"{"model":"a/.b"}"#.as_bytes(),
        r#"{"model":"a/b:-q"}"#.as_bytes(),
        r#"{"model":"a/b:q."}"#.as_bytes(),
        r#"{"model":"owner/repo with spaces"}"#.as_bytes(),
        r#"{"model":"bare-model"}"#.as_bytes(),
        r#"{"model":"org/repo:"}"#.as_bytes(),
        r#"{"model":"org/repo:Q4","extra":"nope"}"#.as_bytes(),
        over_256.as_bytes(),
    ] {
        assert_eq!(
            classify("POST", "/models", None, Some(bad_download)),
            Class::Invalid(Refusal::InvalidModel),
            "bad download body must be refused: {}",
            String::from_utf8_lossy(bad_download)
        );
    }
}

#[test]
fn disallowed_paths_and_methods_are_refused_with_403() {
    // noevia#4178: strict client path allow-list.
    for (method, path, query, body) in [
        ("GET", "/slots", None, None),
        ("GET", "/slots", Some("model=route-code&autoload=0"), None),
        ("POST", "/slots/0", Some("action=save"), None),
        ("POST", "/slots/ssd-kv/purge", None, None),
        ("POST", "/props", None, Some(&b"{}"[..])),
        ("PUT", "/props", None, Some(&b"{}"[..])),
        ("POST", "/models", None, None),
        ("POST", "/models", None, Some(&b"   "[..])),
        ("GET", "/v1/stream", None, None),
        ("GET", "/v1/stream", Some("conv_id=abc&from=1"), None),
        ("DELETE", "/v1/stream", None, None),
        ("DELETE", "/v1/stream", Some("conv_id=abc"), None),
        (
            "GET",
            "/lora-adapters",
            Some("model=route-code&autoload=false"),
            None,
        ),
        (
            "POST",
            "/completion",
            None,
            Some(&br#"{"prompt":"hi"}"#[..]),
        ),
        (
            "POST",
            "/v1/completions",
            None,
            Some(&br#"{"model":"route-code"}"#[..]),
        ),
        ("OPTIONS", "/v1/chat/completions", None, None),
        ("GET", "/v1/chat/completions", None, None),
        ("GET", "/", None, None),
    ] {
        assert_eq!(
            classify(method, path, query, body),
            Class::Invalid(Refusal::PathNotAllowed),
            "{method} {path}?{query:?}"
        );
    }
    assert_eq!(Refusal::PathNotAllowed.http_status(), 403);
    assert_eq!(Refusal::TokenRequired.http_status(), 401);
}

#[test]
fn v1_stream_is_not_exposed_and_returns_403() {
    // noevia#4178: /v1/stream has no in-repo/Hermes/pi-gate caller and is dropped.
    assert_eq!(
        classify("GET", "/v1/stream", Some("conv_id=abc&from=3"), None),
        Class::Invalid(Refusal::PathNotAllowed)
    );
    assert_eq!(
        classify("DELETE", "/v1/stream", Some("conv_id=abc"), None),
        Class::Invalid(Refusal::PathNotAllowed)
    );
}

#[test]
fn queries_too_large_to_check_are_refused() {
    // The router reads every key: a model behind 64 other keys must not go unseen.
    let mut keys: Vec<String> = (0..64).map(|i| format!("k{i}=1")).collect();
    keys.push("model=route-code".into());
    assert_eq!(
        classify("GET", "/props", Some(&keys.join("&")), None),
        Class::Invalid(Refusal::InvalidQuery)
    );
    keys.remove(0);
    // 64 keys with model= and no autoload=false is refused as PathNotAllowed (not InvalidQuery).
    assert_eq!(
        classify("GET", "/props", Some(&keys.join("&")), None),
        Class::Invalid(Refusal::PathNotAllowed)
    );
    // Repeating one key does not count against the key limit, only the length does.
    let repeated = vec!["a=1"; 1000].join("&");
    assert_eq!(
        classify("GET", "/health", Some(&repeated), None),
        Class::Passthrough
    );
    let long = format!("model=route-code&pad={}", "x".repeat(9000));
    assert_eq!(
        classify("GET", "/props", Some(&long), None),
        Class::Invalid(Refusal::InvalidQuery)
    );
    assert_eq!(
        classify(
            "POST",
            "/v1/chat/completions",
            Some(&long),
            Some(br#"{"model":"route-code"}"#)
        ),
        Class::Invalid(Refusal::InvalidQuery)
    );
}

#[test]
fn props_and_metrics_with_model_require_autoload_false() {
    for path in ["/props", "/metrics"] {
        for query in [
            "model=route-code",
            "model=route-code&autoload=true",
            "model=route-code&autoload=1",
            // Empty is the router default, which loads.
            "model=route-code&autoload=",
            "model=route-code&autoload",
            "model=route-code&autoload=1&autoload=1",
            "model=route%2Dcode&autoload=%74rue",
        ] {
            assert_eq!(
                classify("GET", path, Some(query), None),
                Class::Invalid(Refusal::PathNotAllowed),
                "{path}?{query}"
            );
        }
        assert_eq!(
            classify("GET", path, Some("model=route%2Dcode&autoload=false"), None),
            Class::Passthrough,
            "{path}"
        );
        assert_eq!(
            classify("GET", path, Some("model=&autoload=false"), None),
            Class::Invalid(Refusal::InvalidModel),
            "{path}"
        );
    }
}

#[test]
fn generations_and_embeddings_always_need_admission() {
    let body = br#"{"model":"route-code","messages":[],"stream":true}"#;
    assert_eq!(
        classify("POST", "/v1/chat/completions", None, Some(body)),
        model("route-code", false)
    );
    // Even when they ask the router not to load, they run on the model and are counted.
    assert_eq!(
        classify(
            "POST",
            "/v1/chat/completions",
            Some("autoload=false"),
            Some(body)
        ),
        without_autoload("route-code")
    );
    assert_eq!(
        classify(
            "POST",
            "/v1/embeddings",
            None,
            Some(br#"{"model":"embed","input":"x"}"#)
        ),
        model("embed", false)
    );
    // noevia#4178: an unknown route is refused with 403 even when it names a model.
    assert_eq!(
        classify(
            "POST",
            "/v9/new-thing",
            None,
            Some(br#"{"model":"route-code"}"#)
        ),
        Class::Invalid(Refusal::PathNotAllowed)
    );
    assert_eq!(
        classify(
            "POST",
            "/models/load",
            None,
            Some(br#"{"model":"route-code"}"#)
        ),
        model("route-code", true)
    );
}

#[test]
fn posts_without_a_model_pass_through() {
    for body in [
        &b""[..],
        b"  ",
        br#"{"content":"x"}"#,
        br#"[1,2]"#,
        br#""text""#,
    ] {
        assert_eq!(
            classify("POST", "/v1/chat/completions", None, Some(body)),
            Class::Passthrough,
            "{:?}",
            std::str::from_utf8(body)
        );
        assert_eq!(
            classify("POST", "/tokenize", None, Some(body)),
            Class::Passthrough,
            "{:?}",
            std::str::from_utf8(body)
        );
    }
    assert_eq!(
        classify(
            "POST",
            "/tokenize",
            None,
            Some(br#"{"model":"route-code","content":"hi"}"#)
        ),
        model("route-code", false)
    );
}

#[test]
fn unloads_deletes_and_reloads_are_recognised() {
    assert_eq!(
        classify(
            "POST",
            "/models/unload",
            None,
            Some(br#"{"model":"route-code"}"#)
        ),
        Class::Unload {
            model: "route-code".into(),
            force: false,
            delete: false,
            allow_pinned_unload: false,
        }
    );
    assert_eq!(
        classify(
            "POST",
            "/models/unload",
            None,
            Some(br#"{"model":"route-code","force":true}"#)
        ),
        Class::Unload {
            model: "route-code".into(),
            force: true,
            delete: false,
            allow_pinned_unload: false,
        }
    );
    assert_eq!(
        classify(
            "POST",
            "/models/unload",
            None,
            Some(br#"{"model":"route-code","allow_pinned_unload":true}"#)
        ),
        Class::Unload {
            model: "route-code".into(),
            force: false,
            delete: false,
            allow_pinned_unload: true,
        }
    );
    assert_eq!(
        classify(
            "POST",
            "/models/unload",
            None,
            Some(br#"{"model":"route-code","allow_pinned_unload":"yes"}"#)
        ),
        Class::Invalid(Refusal::InvalidJson)
    );
    assert_eq!(
        classify("DELETE", "/models", Some("model=route-code"), None),
        Class::Unload {
            model: "route-code".into(),
            force: false,
            delete: true,
            allow_pinned_unload: false,
        }
    );
    assert_eq!(
        classify("GET", "/models", Some("reload=1"), None),
        Class::Reload
    );
    assert_eq!(
        classify("GET", "/models", Some("reload=0"), None),
        Class::Reload
    );
    // The router serves its listing (and so the reload) on /v1/models as well.
    assert_eq!(
        classify("GET", "/v1/models", Some("reload=1"), None),
        Class::Reload
    );
    assert_eq!(
        classify("HEAD", "/v1/models", Some("reload=yes"), None),
        Class::Reload
    );
}

#[test]
fn hostile_bodies_are_refused() {
    let cases: &[(&str, &[u8], Refusal)] = &[
        ("/v1/chat/completions", b"{not json", Refusal::InvalidJson),
        (
            "/v1/chat/completions",
            br#"{"model":1}"#,
            Refusal::InvalidModel,
        ),
        (
            "/v1/chat/completions",
            br#"{"model":["a"]}"#,
            Refusal::InvalidModel,
        ),
        (
            "/v1/chat/completions",
            br#"{"model":null}"#,
            Refusal::InvalidModel,
        ),
        (
            "/v1/chat/completions",
            br#"{"model":""}"#,
            Refusal::InvalidModel,
        ),
        (
            "/v1/chat/completions",
            br#"{"model":"a\u0000b"}"#,
            Refusal::InvalidModel,
        ),
        (
            "/v1/chat/completions",
            br#"{"model":"a\nb"}"#,
            Refusal::InvalidModel,
        ),
        // A repeated model key could be read differently by the router: refused.
        (
            "/v1/chat/completions",
            br#"{"model":"route-code","model":"route-smart"}"#,
            Refusal::InvalidJson,
        ),
        (
            "/v1/chat/completions",
            br#"{"model":"route-code""#,
            Refusal::InvalidJson,
        ),
        ("/v1/chat/completions", b"[1,", Refusal::InvalidJson),
        ("/models/unload", br#"{}"#, Refusal::InvalidModel),
        ("/models/unload", b"", Refusal::InvalidModel),
        (
            "/models/unload",
            br#"{"model":"x","force":"yes"}"#,
            Refusal::InvalidJson,
        ),
        ("/models/load", br#"[]"#, Refusal::InvalidModel),
    ];
    for (path, body, refusal) in cases {
        assert_eq!(
            classify("POST", path, None, Some(body)),
            Class::Invalid(*refusal),
            "{path} {:?}",
            String::from_utf8_lossy(body)
        );
    }
    let long = format!(r#"{{"model":"{}"}}"#, "m".repeat(257));
    assert_eq!(
        classify("POST", "/v1/chat/completions", None, Some(long.as_bytes())),
        Class::Invalid(Refusal::InvalidModel)
    );
    assert_eq!(
        classify("DELETE", "/models", None, None),
        Class::Invalid(Refusal::InvalidModel)
    );
    assert_eq!(
        classify("POST", "/models", None, Some(br#"{}"#)),
        Class::Invalid(Refusal::InvalidModel)
    );
}

#[test]
fn hostile_paths_are_refused() {
    for path in [
        "/models/%75nload",
        "/v1/../models/unload",
        "/models/./unload",
        "//models/unload",
        "/models//unload",
        "/models/unload/",
        "\\models\\unload",
        "models/unload",
        "/models/unl oad",
        "/mödels",
        "/..",
        "/.",
    ] {
        assert_eq!(
            classify("POST", path, None, Some(br#"{"model":"route-code"}"#)),
            Class::Invalid(Refusal::InvalidPath),
            "{path}"
        );
    }
    let long = format!("/{}", "a".repeat(3000));
    assert_eq!(
        classify("GET", &long, None, None),
        Class::Invalid(Refusal::InvalidPath)
    );
    assert_eq!(
        classify("GET", "/", None, None),
        Class::Invalid(Refusal::PathNotAllowed)
    );
}

#[test]
fn explicit_stream_stop_is_refused_with_403() {
    for q in [Some("conv_id=abc"), Some("conv_id="), None] {
        assert_eq!(
            classify("DELETE", "/v1/stream", q, None),
            Class::Invalid(Refusal::PathNotAllowed)
        );
    }
}

/// The router keeps the last value of a repeated key, others the first: the gate takes neither.
#[test]
fn a_key_with_two_values_is_refused() {
    let chat = br#"{"model":"route-code"}"#;
    for query in [
        "autoload=false&autoload=true",
        "autoload=true&autoload=false",
        "autoload=false&autoload=true&autoload=false",
        "autoload=false&%61utoload=1",
        "autoload=false&autoload=",
        "autoload=false&autoload",
    ] {
        for path in [
            "/v1/chat/completions",
            "/v1/embeddings",
            "/tokenize",
            "/models/load",
        ] {
            assert_eq!(
                classify("POST", path, Some(query), Some(chat)),
                Class::Invalid(Refusal::InvalidQuery),
                "{path}?{query}"
            );
        }
        let read = format!("model=route-code&{query}");
        assert_eq!(
            classify("GET", "/props", Some(&read), None),
            Class::Invalid(Refusal::InvalidQuery),
            "{query}"
        );
    }
    for query in ["reload=&reload=1", "reload=1&reload="] {
        assert_eq!(
            classify("GET", "/models", Some(query), None),
            Class::Invalid(Refusal::InvalidQuery),
            "{query}"
        );
    }
    // The same value twice says one thing.
    assert_eq!(
        classify(
            "GET",
            "/props",
            Some("model=a&autoload=false&autoload=%66alse"),
            None
        ),
        Class::Passthrough
    );
}
