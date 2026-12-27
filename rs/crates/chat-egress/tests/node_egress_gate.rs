//! The per-call tool egress gate and the cloud hold (#844 PR-A) replayed on recorded Node output
//! (`fixtures/node-egress-gate.v1.json`, written by `record_egress_gate.cjs` from chat.cjs's own
//! `egressToolRefusal`, `cloudUngranted`, `isPrivateTool`, `isPublicTool` and `holdForCloud` with the
//! real provider-egress.cjs and dav-parse.wasm), plus the security cases each written to fail
//! against a gate that allows everything and a hold that never holds.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeSet;
use std::sync::OnceLock;

use chat_egress::{
    check_call, cloud_allowed, private_data_refusal, CloudHold, Provider, Route, Storage,
    TurnEgress, Value, Verdict, AUDIT_REASON, PRIVATE_TOOLS_NOTE,
};
use js_json::{wtf16, JValue};

const FIXTURE: &str = include_str!("fixtures/node-egress-gate.v1.json");
const CORE_REF: &str = include_str!("oracle-core.ref");

fn fixture() -> &'static JValue {
    static F: OnceLock<JValue> = OnceLock::new();
    F.get_or_init(|| wtf16::parse(FIXTURE).expect("the fixture is JSON"))
}

fn items<'a>(v: &'a JValue, key: &str) -> &'a [JValue] {
    match v.get(key) {
        JValue::Arr(a) => a,
        _ => &[],
    }
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn json(v: &JValue) -> String {
    wtf16::stringify(v).unwrap()
}

/// provider-egress.cjs `providerProjection(row)`.
fn provider_of(row: &JValue) -> Provider {
    Provider {
        kind: row.get("kind").as_str().map(units),
        external: row.get("external") == &JValue::Bool(true),
        base_url: units(row.get("baseUrl").as_str().unwrap_or_default()),
        label: units(row.get("label").as_str().unwrap_or_default()),
    }
}

/// provider-egress.cjs `storageProjection(storage)`.
fn storage_of(s: &JValue) -> Option<Storage> {
    if s.is_nullish() {
        return None;
    }
    Some(Storage {
        kind: s.get("kind").as_str().map(units),
        corpus_root: units(s.get("corpusRoot").as_str().unwrap_or_default()),
        base_url: units(s.get("baseUrl").as_str().unwrap_or_default()),
        ..Storage::default()
    })
}

fn route_of(key: &str) -> Route {
    match key {
        "none" => Route::None,
        "local" => Route::Local,
        "cloudGranted" => Route::Cloud {
            hybrid_ungranted: false,
        },
        "cloudUngranted" => Route::Cloud {
            hybrid_ungranted: true,
        },
        other => panic!("route {other}"),
    }
}

fn args(s: &str) -> Value {
    Value::Str(units(s))
}

/// The frame's tool sets as core computes them for the recorded catalogue: `isPrivateTool`,
/// `isPublicTool` (as recorded per name) and the names the boxes offer.
type Sets = (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>);

fn sets() -> &'static Sets {
    static S: OnceLock<Sets> = OnceLock::new();
    S.get_or_init(|| sets_of(fixture()))
}

fn sets_of(f: &JValue) -> Sets {
    let (mut private, mut public) = (BTreeSet::new(), BTreeSet::new());
    for c in items(f, "gate") {
        let name = c.get("name").as_str().unwrap().to_string();
        if c.get("private").as_bool() == Some(true) {
            private.insert(name.clone());
        }
        if c.get("public").as_bool() == Some(true) {
            public.insert(name);
        }
    }
    let mut known = BTreeSet::new();
    for b in items(f, "boxes") {
        for t in items(b, "tools") {
            known.insert(t.get("function").get("name").as_str().unwrap().to_string());
        }
    }
    (private, public, known)
}

fn turn(route: Route) -> TurnEgress {
    let (private_tools, public_tools, known_tools) = sets().clone();
    TurnEgress {
        external: false,
        route,
        private_stripped: false,
        private_tools,
        public_tools,
        known_tools,
    }
}

fn provider(key: &str) -> Provider {
    provider_of(fixture().get("providers").get(key))
}

fn storage(key: &str) -> Option<Storage> {
    storage_of(fixture().get("storages").get(key))
}

fn text(v: &Verdict) -> &str {
    match v {
        Verdict::Refuse { text, audit } => {
            assert_eq!(*audit, AUDIT_REASON);
            text
        }
        Verdict::Allow => panic!("allowed"),
    }
}

const ALL_ROUTES: [Route; 4] = [
    Route::None,
    Route::Local,
    Route::Cloud {
        hybrid_ungranted: false,
    },
    Route::Cloud {
        hybrid_ungranted: true,
    },
];

#[test]
fn the_fixture_names_its_node_sources() {
    let f = fixture();
    assert_eq!(f.get("version").as_num(), Some(1.0));
    for file in [
        "server/chat.cjs",
        "server/provider-egress.cjs",
        "server/tools-mode.cjs",
        "server/routing-modes.cjs",
        "server/dav-parse-wasm.cjs",
        "server/dav-parse.lock",
    ] {
        assert_eq!(
            f.get("sources")
                .get(file)
                .as_str()
                .unwrap_or_default()
                .len(),
            64,
            "{file}"
        );
    }
    assert_eq!(f.get("wasm").as_str().unwrap().len(), 64);
    for block in ["hold", "provider", "egress", "classify", "note"] {
        assert_eq!(
            f.get("blocks")
                .get(block)
                .get("sha256")
                .as_str()
                .unwrap()
                .len(),
            64,
            "{block}"
        );
    }
    assert_eq!(CORE_REF.trim().len(), 40);
}

#[test]
fn diary_tool_refused_for_every_external_kind() {
    let call = args(r#"{"query":"qa"}"#);
    let storage = storage("set");
    for key in ["external", "chatgpt", "trial", "nonAscii"] {
        let v = check_call(
            &turn(Route::None),
            Some(&provider(key)),
            "diary_search",
            &call,
            storage.as_ref(),
        );
        assert!(
            text(&v).ends_with(": Diary content is never sent to an external provider."),
            "{key}: {v:?}"
        );
    }
    // The label falls back as Node's does.
    let v = check_call(
        &turn(Route::None),
        Some(&provider("chatgpt")),
        "diary_search",
        &call,
        None,
    );
    assert!(text(&v).contains("with an external provider:"), "{v:?}");
    // A cloud route's row is external whatever the row says; so is the frame's verdict.
    let v = check_call(
        &turn(ALL_ROUTES[2]),
        Some(&provider("default")),
        "diary_search",
        &call,
        storage.as_ref(),
    );
    assert!(text(&v).contains("Diary content is never sent"), "{v:?}");
    let mut ext = turn(Route::None);
    ext.external = true;
    let v = check_call(
        &ext,
        Some(&provider("default")),
        "diary_search",
        &call,
        storage.as_ref(),
    );
    assert!(text(&v).contains("Diary content is never sent"), "{v:?}");
    let v = check_call(&ext, None, "diary_search", &call, storage.as_ref());
    assert!(text(&v).contains("Diary content is never sent"), "{v:?}");
}

#[test]
fn storage_path_in_diary_refused_external() {
    let storage = storage("set");
    let e = turn(Route::None);
    let p = provider("external");
    for (name, a, says) in [
        (
            "nc_webdav_read_file",
            r#"{"path":"/QA Diary/2026-01-01.md"}"#,
            "that path is in the Diary folder",
        ),
        (
            "nc_webdav_read_file",
            r#"{"path":"QA Diary"}"#,
            "that path is in the Diary folder",
        ),
        (
            "nc_webdav_search_files",
            r#"{"path":"/","query":"qa"}"#,
            "that folder contains the Diary folder",
        ),
        (
            "nc_webdav_search_files",
            r#"{"query":"qa"}"#,
            "needs a folder to search in",
        ),
        (
            "nc_webdav_read_file",
            r#"{"fileId":"123"}"#,
            "addresses a file by id",
        ),
        ("nc_webdav_read_file", "{}", "names no path"),
        ("nc_webdav_read_file", "{bad", "arguments could not be read"),
    ] {
        let v = check_call(&e, Some(&p), name, &args(a), storage.as_ref());
        assert!(text(&v).contains(says), "{name} {a}: {v:?}");
    }
    // Outside the Diary folder it runs.
    let v = check_call(
        &e,
        Some(&p),
        "nc_webdav_read_file",
        &args(r#"{"path":"/Documents/qa.md"}"#),
        storage.as_ref(),
    );
    assert_eq!(v, Verdict::Allow);
}

#[test]
fn unknown_storage_root_closes_storage() {
    let e = turn(Route::None);
    let p = provider("external");
    let call = args(r#"{"path":"/Documents/qa.md"}"#);
    for storage in [storage("noRoot"), storage("nonAscii"), storage("none")] {
        let v = check_call(&e, Some(&p), "nc_webdav_read_file", &call, storage.as_ref());
        assert!(
            text(&v).contains("the Diary folder could not be identified, so storage is closed"),
            "{storage:?}: {v:?}"
        );
    }
}

#[test]
fn private_tool_refused_on_ungranted_cloud() {
    let e = turn(ALL_ROUTES[3]);
    for key in ["default", "plain", "external"] {
        for name in [
            "read_project_file",
            "gdrive_search",
            "nc_webdav_read_file",
            "nc_webdav_list_directory",
            "mcp_qa_lookup",
            "diary_search",
        ] {
            let v = check_call(
                &e,
                Some(&provider(key)),
                name,
                &args(r#"{"path":"/Documents/qa.md"}"#),
                storage("set").as_ref(),
            );
            assert_eq!(text(&v), private_data_refusal(name), "{key} {name}");
        }
    }
}

#[test]
fn public_tool_allowed_on_ungranted_cloud() {
    let e = turn(ALL_ROUTES[3]);
    for name in [
        "web_search",
        "web_fetch",
        "wikipedia_search",
        "crawl_page",
        "list_files",
    ] {
        let v = check_call(
            &e,
            Some(&provider("external")),
            name,
            &args(r#"{"query":"qa"}"#),
            storage("set").as_ref(),
        );
        assert_eq!(v, Verdict::Allow, "{name}");
    }
}

#[test]
fn local_provider_never_refused() {
    let f = fixture();
    for route in [Route::None, Route::Local] {
        let e = turn(route);
        for key in ["default", "plain"] {
            for c in items(f, "gate") {
                let name = c.get("name").as_str().unwrap();
                for storage in [storage("set"), storage("none")] {
                    let v = check_call(
                        &e,
                        Some(&provider(key)),
                        name,
                        &args(c.get("args").as_str().unwrap()),
                        storage.as_ref(),
                    );
                    assert_eq!(v, Verdict::Allow, "{key} {route:?} {name}");
                }
            }
        }
    }
    // Nor is any local turn held.
    let e = turn(Route::Local);
    let mut hold = CloudHold::default();
    assert!(e
        .hold(&mut hold, "diary_search", "password=hunter22")
        .is_none());
}

#[test]
fn unknown_tool_refused_on_ungranted_cloud() {
    let e = turn(ALL_ROUTES[3]);
    for name in ["qa_unknown_tool", "Diary-x", "DIARY_search", ""] {
        for key in ["default", "external"] {
            let v = check_call(
                &e,
                Some(&provider(key)),
                name,
                &args("{}"),
                storage("set").as_ref(),
            );
            assert_eq!(text(&v), private_data_refusal(name), "{key} {name:?}");
        }
    }
    // Granted, the same names run as in Node.
    let v = check_call(
        &turn(ALL_ROUTES[2]),
        Some(&provider("external")),
        "qa_unknown_tool",
        &args("{}"),
        None,
    );
    assert_eq!(v, Verdict::Allow);
}

#[test]
fn hold_first_hit_wins() {
    let e = turn(ALL_ROUTES[2]);
    let mut hold = CloudHold::default();
    assert!(e
        .hold(&mut hold, "web_search", "QA weather is fine")
        .is_none());
    let h = e
        .hold(&mut hold, "nc_webdav_read_file", "DE89370400440532013000")
        .expect("held");
    assert_eq!(h.flag, "iban");
    assert_eq!(h.line, "[routing] tool result held from cloud flag=iban");
    // Nothing after the first hit is held again, a Diary tool's result included.
    assert!(e
        .hold(&mut hold, "web_search", "password=hunter22")
        .is_none());
    assert!(e.hold(&mut hold, "diary_search", "QA").is_none());
    assert_eq!(hold.held, Some("iban"));
    // A Diary tool's result is held whatever it says.
    let mut hold = CloudHold::default();
    assert_eq!(
        e.hold(&mut hold, "Diary-x", "").map(|h| h.flag),
        Some("diary")
    );
    // The health rule only for a tool that is not positively public.
    let mut hold = CloudHold::default();
    assert!(e
        .hold(&mut hold, "web_search", "diagnosed with diabetes")
        .is_none());
    assert_eq!(
        e.hold(&mut hold, "qa_unknown_tool", "diagnosed with diabetes")
            .map(|h| h.flag),
        Some("health")
    );
}

#[test]
fn hold_only_on_cloud_route() {
    for route in ALL_ROUTES {
        for external in [false, true] {
            let mut e = turn(route);
            e.external = external;
            let mut hold = CloudHold::default();
            let held = e.hold(&mut hold, "web_search", "password=hunter22");
            assert_eq!(
                held.is_some(),
                matches!(route, Route::Cloud { .. }),
                "{route:?} external {external}"
            );
            assert_eq!(
                cloud_allowed(&e),
                matches!(route, Route::Cloud { .. }),
                "{route:?}"
            );
        }
    }
}

#[test]
fn fixture_parity_all_cases() {
    let f = fixture();
    let (mut failed, mut total, mut differences, mut strict_diary_4249) =
        (Vec::new(), 0usize, 0usize, 0usize);
    let p1 = items(f, "gate")
        .iter()
        .find(|c| {
            c.get("route").as_str() == Some("cloudUngranted")
                && c.get("name").as_str() == Some("read_project_file")
        })
        .unwrap();
    assert_eq!(
        p1.get("refusal").as_str(),
        Some(private_data_refusal("read_project_file").as_str())
    );
    for c in items(f, "gate") {
        total += 1;
        let name = c.get("name").as_str().unwrap();
        let e = turn(route_of(c.get("route").as_str().unwrap()));
        let p = provider(c.get("provider").as_str().unwrap());
        let s = storage(c.get("storage").as_str().unwrap());
        let got = check_call(
            &e,
            Some(&p),
            name,
            &args(c.get("args").as_str().unwrap()),
            s.as_ref(),
        );
        let node = c.get("refusal").as_str();
        let want = match c.get("difference").as_str() {
            Some("unknown-tool-ungranted-cloud") => {
                differences += 1;
                // Only ever an extra refusal: Node runs the call.
                assert_eq!(node, None, "{}", json(c));
                Some(private_data_refusal(name))
            }
            Some(other) => panic!("unnamed difference {other}"),
            None if node.is_none()
                && policy_leaves::diary_scope::is_diary_tool(name)
                && (e.external
                    || e.cloud_route()
                    || provider_egress::external_strict(Some(&p))) =>
            {
                // #4249: the frozen fixture was recorded when provider-egress.cjs matched only
                // lowercase `/^diary_/`. Both Node (provider-egress.cjs) and Rust (check_call)
                // now route through the shared Diary tool normaliser and strictly refuse mixed-case
                // or hyphenated Diary names (e.g. `Diary-x`, `DIARY_search`) on external/cloud routes.
                strict_diary_4249 += 1;
                let label = if p.label.is_empty() {
                    "an external provider".to_string()
                } else {
                    String::from_utf16_lossy(&p.label)
                };
                Some(format!(
                    "ERROR: {name} is not available with {label}: Diary content is never sent to an external provider."
                ))
            }
            None => node.map(str::to_string),
        };
        let got_text = match &got {
            Verdict::Allow => None,
            Verdict::Refuse { text, audit } => {
                assert_eq!(*audit, AUDIT_REASON);
                Some(text.clone())
            }
        };
        if got_text != want
            || e.is_private(name) != (c.get("private").as_bool() == Some(true))
            || e.is_public(name) != (c.get("public").as_bool() == Some(true))
        {
            failed.push(format!("{}: got {got_text:?}", json(c)));
        }
    }
    assert!(total > 2000 && differences > 50, "{total} {differences}");
    assert_eq!(
        strict_diary_4249, 112,
        "expected exact 112 #4249 strict Diary refusals"
    );

    for t in items(f, "hold") {
        total += 1;
        let e = turn(route_of(t.get("route").as_str().unwrap()));
        let mut hold = CloudHold::default();
        let (mut logs, mut lines) = (Vec::new(), Vec::new());
        let mut ok = true;
        for call in items(t, "calls") {
            let name = call.get("name").as_str().unwrap();
            ok &= Some(e.is_public(name)) == call.get("public").as_bool();
            let held = e.hold(&mut hold, name, call.get("text").as_str().unwrap());
            ok &= Some(held.is_some()) == call.get("held").as_bool();
            if let Some(h) = held {
                logs.push(h.log);
                lines.push(JValue::from(h.line));
            }
        }
        ok &= hold.held == t.get("held").as_str();
        ok &= json(&JValue::Arr(logs)) == json(t.get("logs"));
        ok &= json(&JValue::Arr(lines)) == json(t.get("lines"));
        if !ok {
            failed.push(format!("hold {}", json(t)));
        }
    }
    assert!(items(f, "hold")
        .iter()
        .any(|t| t.get("held").as_str().is_some()));

    for n in items(f, "note") {
        total += 1;
        let mut e = turn(route_of(n.get("route").as_str().unwrap()));
        e.private_stripped = n.get("privateStripped").as_bool().unwrap();
        let want = match items(n, "messages") {
            [] => None,
            [m] => Some(m.get("content").as_str().unwrap()),
            other => panic!("{other:?}"),
        };
        if e.system_note() != want {
            failed.push(format!("note {}", json(n)));
        }
    }
    assert!(items(f, "note").iter().any(|n| items(n, "messages")
        .first()
        .and_then(|m| m.get("content").as_str())
        == Some(PRIVATE_TOOLS_NOTE)));
    assert!(
        failed.is_empty(),
        "{} of {total} differ from Node:\n{}",
        failed.len(),
        failed[..failed.len().min(5)].join("\n")
    );
}

#[test]
fn hold_uses_shared_diary_tool_normaliser_4249() {
    for name in [
        "\u{202A}diary_read",
        "\u{2066}diary_search",
        "D\u{FE0F}iary_append",
        "\u{061C}diary_read",
        "\u{E0001}diary_search",
        "\u{3164}diary_read",
        "\u{17B4}diary_read",
        "mcp__noevia_diary__search",
    ] {
        assert_eq!(
            chat_egress::tool_result_flag(name, "plain text", true),
            Some("diary"),
            "tool_result_flag must catch {name:?}"
        );
    }
}

#[test]
fn check_call_uses_shared_diary_tool_normaliser_4249() {
    let egress = chat_egress::TurnEgress {
        external: true,
        known_tools: [
            "Diary_search",
            "\u{2066}diary_search",
            "D\u{FE0F}iary_append",
            "mcp__noevia_diary__search",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        ..Default::default()
    };
    let ext = chat_egress::Provider {
        kind: Some("openai".encode_utf16().collect()),
        external: true,
        base_url: "https://api.openai.com/v1".encode_utf16().collect(),
        label: "OpenAI".encode_utf16().collect(),
    };
    for name in [
        "Diary_search",
        "\u{2066}diary_search",
        "D\u{FE0F}iary_append",
        "mcp__noevia_diary__search",
    ] {
        match chat_egress::check_call(
            &egress,
            Some(&ext),
            name,
            &prompt_framing::json::Value::Null,
            None,
        ) {
            chat_egress::Verdict::Refuse { text, .. } => {
                assert!(
                    text.contains("Diary content is never sent to an external provider"),
                    "unexpected refusal for {name:?}: {text}"
                );
            }
            chat_egress::Verdict::Allow => {
                panic!("check_call must refuse {name:?} on external provider");
            }
        }
    }
}
