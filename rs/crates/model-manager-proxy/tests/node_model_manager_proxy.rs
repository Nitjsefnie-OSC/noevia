//! Replays `fixtures/node-model-manager-proxy.v1.json` (written by `record_model_manager_proxy.cjs`
//! from core's own createModelRoutes(...) with stubs of the outside world) through the crate: the
//! status, the body text, Cache-Control, the throw, the reranker-settings lock, and every host call
//! in order with its arguments (the forwarded request among them).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use js_json::{wtf16, JValue};
use model_manager_proxy::evidence::throughput_records;
use model_manager_proxy::{
    handle, protected_action, Caps, Config, Fetch, HoldError, Host, Outcome, PresetHoldError,
    Reply, Request, Thrown, BODY_LIMIT,
};
use std::collections::VecDeque;

fn fixture() -> JValue {
    wtf16::parse(include_str!("fixtures/node-model-manager-proxy.v1.json"))
        .expect("the fixture parses")
}

fn list<'a>(f: &'a JValue, key: &str) -> &'a [JValue] {
    match f.get(key) {
        JValue::Arr(items) if !items.is_empty() => items,
        _ => panic!("the fixture has no {key}"),
    }
}

fn show(v: &JValue) -> String {
    wtf16::stringify(v).unwrap_or_else(|| "undefined".into())
}

fn text(v: &JValue) -> String {
    v.as_str().map(str::to_string).unwrap_or_default()
}

/// The recorder's `padded(total)`.
fn padded(total: usize) -> Vec<u8> {
    let (head, tail) = (r#"{"aliases":["qa-chat"],"pad":""#, r#""}"#);
    let mut out = head.as_bytes().to_vec();
    out.resize(total - tail.len(), b'x');
    out.extend_from_slice(tail.as_bytes());
    out
}

/// Standard base64 (the recorder's `toString('base64')`).
fn unbase64(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("base64"),
    };
    let digits: Vec<u8> = text.bytes().filter(|&c| c != b'=').map(value).collect();
    let mut out = Vec::new();
    for chunk in digits.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, d)| n | (u32::from(*d) << (18 - 6 * i)));
        out.extend(n.to_be_bytes().iter().skip(1).take(chunk.len() - 1));
    }
    out
}

/// The body the case sent (`None`: more than the limit).
fn body_of(c: &JValue) -> Option<Vec<u8>> {
    let bytes = match (c.get("body"), c.get("base64"), c.get("padded")) {
        (JValue::Str(s), _, _) => s.as_bytes().to_vec(),
        (_, JValue::Str(b), _) => unbase64(b),
        (_, _, JValue::Num(n)) => padded(*n as usize),
        _ => Vec::new(),
    };
    (bytes.len() <= BODY_LIMIT).then_some(bytes)
}

fn thrown(t: &JValue) -> Thrown {
    Thrown {
        status: t.get("status").clone(),
        message: text(t.get("message")),
    }
}

struct Fake {
    name: String,
    calls: VecDeque<JValue>,
    now: f64,
    /// The route judges a parsed body and forwards it written again.
    normalise: bool,
    /// A named difference: no recorded calls to follow; it must not reach the model manager.
    permissive: bool,
}

impl Fake {
    fn next(&mut self, call: &str) -> JValue {
        if self.permissive {
            assert_ne!(call, "fetch", "{}: a named difference forwarded", self.name);
            return JValue::Undefined;
        }
        let c = self
            .calls
            .pop_front()
            .unwrap_or_else(|| panic!("{}: asked {call}, Node asked nothing more", self.name));
        assert_eq!(
            c.get("call").as_str(),
            Some(call),
            "{}: asked {call}, Node asked {}",
            self.name,
            show(&c)
        );
        c
    }

    fn same(&self, what: &str, ours: &JValue, node: &JValue) {
        if self.permissive {
            return;
        }
        assert_eq!(show(ours), show(node), "{}: {what}", self.name);
    }
}

impl Host for Fake {
    fn reranker_settings(&mut self) -> Result<(), Thrown> {
        let c = self.next("rerankerSettings");
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(())
    }
    fn invalidate_model_reads(&mut self) {
        self.next("invalidateModelReads");
    }
    fn embedding_protection_unknown(&mut self) -> bool {
        self.next("embeddingProtectionUnknown").get("answer") == &JValue::Bool(true)
    }
    fn is_system_model(&mut self, key: &str) -> bool {
        let c = self.next("isSystemModel");
        self.same("isSystemModel id", &JValue::from(key), c.get("id"));
        c.get("answer") == &JValue::Bool(true)
    }
    fn is_sidecar_model(&mut self, name: &str) -> Result<bool, Thrown> {
        let c = self.next("isSidecarModel");
        self.same("isSidecarModel name", &JValue::from(name), c.get("name"));
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(c.get("answer") == &JValue::Bool(true))
    }
    fn is_reranker_model(&mut self, name: &str) -> Result<bool, Thrown> {
        let c = self.next("isRerankerModel");
        self.same("isRerankerModel name", &JValue::from(name), c.get("name"));
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(c.get("answer") == &JValue::Bool(true))
    }
    fn served_catalogue(&mut self) -> Result<JValue, Thrown> {
        let c = self.next("servedCatalogue");
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(c.get("answer").clone())
    }
    fn load_refusal(&mut self, alias: &str) -> JValue {
        let c = self.next("loadRefusal");
        self.same("loadRefusal alias", &JValue::from(alias), c.get("alias"));
        c.get("answer").clone()
    }
    fn sweep_hold(&mut self, reason: &str) -> Result<(), HoldError> {
        let c = self.next("sweepHold");
        self.same("sweepHold reason", &JValue::from(reason), c.get("reason"));
        self.same(
            "sweepHold recovery",
            &JValue::Bool(false),
            c.get("recovery"),
        );
        if c.get("answer").as_str() == Some("granted") {
            return Ok(());
        }
        let r = c.get("refused");
        Err(HoldError {
            status: r.get("status").clone(),
            code: r.get("code").clone(),
        })
    }
    fn sweep_release(&mut self) {
        self.next("sweepRelease");
    }
    fn sweep_watch(&mut self, models: usize) {
        let c = self.next("sweepWatch");
        self.same(
            "sweepWatch models",
            &JValue::Num(models as f64),
            c.get("models"),
        );
    }
    fn scan_cache_get(&mut self) -> JValue {
        let c = self.next("scanCacheGet");
        self.same("scanCacheGet key", &JValue::from("models"), c.get("key"));
        c.get("answer").clone()
    }
    fn scan_cache_set(&mut self, body: &JValue) {
        let c = self.next("scanCacheSet");
        self.same("scanCacheSet key", &JValue::from("models"), c.get("key"));
        self.same("scanCacheSet body", body, c.get("body"));
    }
    fn scan_cache_clear(&mut self) {
        self.next("scanCacheClear");
    }
    fn preset_refusal(&mut self, name: &str, options: &JValue) -> Result<JValue, Thrown> {
        let c = self.next("presetRefusal");
        self.same("presetRefusal name", &JValue::from(name), c.get("name"));
        self.same("presetRefusal options", options, c.get("options"));
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(c.get("answer").clone())
    }
    fn sizing_budget_gib(&mut self) -> JValue {
        self.next("sizingBudgetGib").get("answer").clone()
    }
    fn fetch(&mut self, request: &Fetch) -> Option<Reply> {
        let c = self.next("fetch");
        self.same(
            "fetch url",
            &JValue::from(request.url.as_str()),
            c.get("url"),
        );
        self.same(
            "fetch method",
            &JValue::from(request.method.as_str()),
            c.get("method"),
        );
        let headers = JValue::Obj(
            request
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), JValue::from(v.as_str())))
                .collect(),
        );
        self.same("fetch headers", &headers, c.get("headers"));
        let body = request
            .body
            .as_deref()
            .map_or(JValue::Undefined, JValue::from);
        let node_body = match (self.normalise, c.get("body")) {
            (true, JValue::Str(raw)) if raw.is_empty() => JValue::from("{}"),
            (true, JValue::Str(raw)) => JValue::Str(show(&wtf16::parse(raw).unwrap())),
            (_, other) => other.clone(),
        };
        self.same("fetch body", &body, &node_body);
        self.same(
            "fetch timeout",
            &JValue::Num(request.timeout_ms as f64),
            c.get("timeoutMs"),
        );
        let a = c.get("answer");
        if a.is_nullish() {
            return None;
        }
        Some(Reply {
            ok: a.get("ok") == &JValue::Bool(true),
            status: a.get("status").as_num().unwrap() as u16,
            body: a.get("body").clone(),
        })
    }
    fn preset_hold(&mut self) -> Result<(), PresetHoldError> {
        let c = self.next("presetHold");
        if !c.get("threw").is_nullish() {
            return Err(PresetHoldError::Threw(thrown(c.get("threw"))));
        }
        match c.get("answer").as_str() {
            Some("granted") => Ok(()),
            Some("refused") => Err(PresetHoldError::Refused),
            other => panic!("{}: presetHold {other:?}", self.name),
        }
    }
    fn preset_reload(&mut self) -> Result<(), Thrown> {
        let c = self.next("presetReload");
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(())
    }
    fn preset_release(&mut self) {
        self.next("presetRelease");
    }
    fn reload_presets(&mut self) {
        self.next("reloadPresets");
    }
    fn now_ms(&mut self) -> f64 {
        self.now
    }
    fn record_evidence(&mut self, model: &JValue, record: &JValue) {
        let c = self.next("recordEvidence");
        self.same("recordEvidence model", model, c.get("model"));
        self.same("recordEvidence record", record, c.get("record"));
    }
    fn unload(&mut self, id: &JValue) -> bool {
        let c = self.next("unload");
        self.same("unload id", id, c.get("id"));
        c.get("answer") == &JValue::Bool(true)
    }
    fn clear_role_references(&mut self, id: &JValue) -> Result<JValue, Thrown> {
        let c = self.next("clearRoleReferences");
        self.same("clearRoleReferences id", id, c.get("id"));
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(c.get("answer").clone())
    }
    fn forget_model_state(&mut self, id: &JValue) -> Result<(), Thrown> {
        let c = self.next("forgetModelState");
        self.same("forgetModelState id", id, c.get("id"));
        if !c.get("threw").is_nullish() {
            return Err(thrown(c.get("threw")));
        }
        Ok(())
    }
}

fn config(c: &JValue, defaults: &JValue) -> Config {
    let env = match c.get("env") {
        JValue::Undefined => defaults.get("env"),
        e => e,
    };
    let caps_list = match c.get("caps") {
        JValue::Undefined => defaults.get("caps"),
        e => e,
    };
    let has = |name: &str| match caps_list {
        JValue::Arr(items) => items.iter().any(|x| x.as_str() == Some(name)),
        _ => false,
    };
    Config {
        loader_url: env.get("url").as_str().map(str::to_string),
        loader_token: env.get("token").as_str().map(str::to_string),
        caps: Caps {
            load_refusal: has("loadRefusal"),
            preset_refusal: has("presetRefusal"),
            sizing_budget: has("sizingBudgetGib"),
            preset_writer: has("writePresets"),
            reload_presets: has("reloadPresets"),
            record_evidence: has("recordEvidence"),
            unload: has("unload"),
            sweep_guard: has("holdMaintenance"),
        },
        pinned_brain_model: None,
    }
}

#[test]
fn every_recorded_request_answers_as_core() {
    let f = fixture();
    let defaults = f.get("defaults");
    let mut answered = 0;
    let mut differences = 0;
    for c in list(&f, "cases") {
        let name = text(c.get("name"));
        let e = c.get("expect");
        let method = text(c.get("method"));
        let path = text(c.get("p"));
        let search = text(c.get("search"));
        let role = c.get("role").as_str().unwrap_or("admin").to_string();
        let body = body_of(c);
        let calls: VecDeque<JValue> = match e.get("calls") {
            JValue::Arr(items) => items.iter().cloned().collect(),
            _ => VecDeque::new(),
        };
        let difference = c.get("difference");
        let guarded = path
            .strip_prefix(model_manager_proxy::PREFIX)
            .and_then(model_manager_proxy::manager_path)
            .is_some_and(|rest| {
                (method == "POST"
                    && matches!(
                        rest.as_str(),
                        "benchmark/start" | "benchmark/sweep" | "models/delete"
                    ))
                    || (method == "PUT"
                        && model_manager_proxy::section_name(&rest).is_some()
                        && !model_manager_proxy::section_rename(&rest))
            });
        let mut host = Fake {
            normalise: guarded,
            permissive: !matches!(difference, JValue::Undefined),
            name: name.clone(),
            calls,
            now: c
                .get("now")
                .as_num()
                .or_else(|| defaults.get("now").as_num())
                .unwrap(),
        };
        let req = Request {
            method: &method,
            path: &path,
            search: &search,
            role: &role,
            body: body.as_deref(),
        };
        assert_eq!(
            protected_action(&method, &path, &role),
            e.get("locked") == &JValue::Bool(true),
            "{name}: the reranker-settings lock"
        );
        match handle(&req, &config(c, defaults), &mut host) {
            Outcome::Pass => {
                assert_eq!(e.get("passed"), &JValue::Bool(true), "{name}: passed");
                // The bare `/api/model-manager` is outside the block: the reads fence of models.cjs's
                // prelude and wrapper is all core did with it here.
                assert!(
                    host.calls
                        .iter()
                        .all(|c| c.get("call").as_str() == Some("invalidateModelReads")),
                    "{name}: calls left"
                );
            }
            Outcome::Core => panic!("{name}: sent to core"),
            Outcome::Answer(a) if !matches!(difference, JValue::Undefined) => {
                assert_eq!(
                    Some(f64::from(a.status)),
                    difference.get("status").as_num(),
                    "{name}: the named difference's status"
                );
                assert_eq!(
                    wtf16::stringify(&a.body).as_deref(),
                    difference.get("bodyJson").as_str(),
                    "{name}: the named difference's body"
                );
                differences += 1;
            }
            Outcome::Answer(a) => {
                assert_eq!(
                    Some(f64::from(a.status)),
                    e.get("status").as_num(),
                    "{name}: status"
                );
                assert_eq!(
                    wtf16::stringify(&a.body).as_deref(),
                    e.get("bodyJson").as_str(),
                    "{name}: body"
                );
                assert_eq!(
                    a.no_store,
                    e.get("noStore") == &JValue::Bool(true),
                    "{name}: Cache-Control"
                );
                assert_eq!(
                    a.thrown,
                    e.get("threw") == &JValue::Bool(true),
                    "{name}: thrown"
                );
                assert!(
                    host.calls.is_empty(),
                    "{name}: Node asked more: {}",
                    host.calls.iter().map(show).collect::<Vec<_>>().join(" ")
                );
                answered += 1;
            }
        }
    }
    assert!(answered > 900, "{answered} answered");
    assert!(differences > 40, "{differences} named differences");
}

#[test]
fn throughput_records_match_benchmark_evidence() {
    let f = fixture();
    for (i, c) in list(&f, "evidence").iter().enumerate() {
        let now = c.get("now").as_num().unwrap();
        let got = throughput_records(c.get("detail"), now);
        match c.get("threw").as_num() {
            Some(status) => {
                let t = got.expect_err("Node threw");
                assert_eq!(f64::from(t.answer().0), status, "evidence {i}");
            }
            None => {
                let out = JValue::Arr(
                    got.unwrap_or_else(|_| panic!("evidence {i} threw"))
                        .into_iter()
                        .map(|(model, record)| JValue::obj([("model", model), ("record", record)]))
                        .collect(),
                );
                assert_eq!(show(&out), show(c.get("out")), "evidence {i}");
            }
        }
    }
}

#[test]
fn the_token_stays_out_of_debug() {
    let cfg = Config {
        loader_url: Some("http://qa-loader.invalid".into()),
        loader_token: Some("qa-secret-token".into()),
        caps: Caps::default(),
        pinned_brain_model: None,
    };
    assert!(!format!("{cfg:?}").contains("qa-secret"));
    let fetch = Fetch {
        url: "http://qa-loader.invalid/api/v1/models".into(),
        method: "GET".into(),
        headers: vec![("X-Model-Loader-Token".into(), "qa-secret-token".into())],
        body: None,
        timeout_ms: 1,
    };
    assert!(!format!("{fetch:?}").contains("qa-secret"));
}

/// sbstndalton/noevia#3560 F4 & #3571: `POST benchmark/start` respects `chatCapable` from the
/// structural classifier: `chatCapable: true` skips the `/embed|rerank/i` name fallback (while
/// labels and system roles still refuse), `chatCapable: false` refuses unlabelled non-chat models,
/// and absent `chatCapable` preserves the legacy name fallback.
#[test]
fn benchmark_start_respects_chat_capable_over_name() {
    let run = |aliases: &str, catalogue: JValue, system: bool, ok_forward: bool| {
        let mut calls = VecDeque::new();
        calls.push_back(JValue::obj([("call", JValue::from("rerankerSettings"))]));
        calls.push_back(JValue::obj([(
            "call",
            JValue::from("invalidateModelReads"),
        )]));
        calls.push_back(JValue::obj([
            ("call", JValue::from("servedCatalogue")),
            ("answer", catalogue),
        ]));
        for id in aliases
            .trim_matches(['[', ']'])
            .split(',')
            .map(|x| x.trim().trim_matches('"'))
        {
            calls.push_back(JValue::obj([
                ("call", JValue::from("isSystemModel")),
                ("id", JValue::from(id)),
                ("answer", JValue::Bool(system && id == "sys-one")),
            ]));
        }
        if ok_forward {
            calls.push_back(JValue::obj([("call", JValue::from("scanCacheClear"))]));
            calls.push_back(JValue::obj([
                ("call", JValue::from("fetch")),
                (
                    "url",
                    JValue::from("http://qa-loader.invalid:8090/api/v1/benchmark/start"),
                ),
                ("method", JValue::from("POST")),
                (
                    "headers",
                    JValue::obj([
                        ("Content-Type", JValue::from("application/json")),
                        ("X-Model-Loader-Token", JValue::from("qa-loader-token")),
                    ]),
                ),
                ("body", JValue::from(format!("{{\"aliases\":{aliases}}}"))),
                ("timeoutMs", JValue::Num(600_000.0)),
                (
                    "answer",
                    JValue::obj([
                        ("ok", JValue::Bool(true)),
                        ("status", JValue::Num(200.0)),
                        ("body", JValue::obj([("ok", JValue::Bool(true))])),
                    ]),
                ),
            ]));
        }
        calls.push_back(JValue::obj([(
            "call",
            JValue::from("invalidateModelReads"),
        )]));
        let mut host = Fake {
            normalise: true,
            permissive: false,
            name: "benchmark_start_chat_capable".into(),
            calls,
            now: 1_700_000_000_000.0,
        };
        let cfg = Config {
            loader_url: Some("http://qa-loader.invalid:8090".into()),
            loader_token: Some("qa-loader-token".into()),
            caps: Caps::default(),
            pinned_brain_model: None,
        };
        let body = format!("{{\"aliases\":{aliases}}}");
        let req = Request {
            method: "POST",
            path: "/api/model-manager/benchmark/start",
            search: "",
            role: "admin",
            body: Some(body.as_bytes()),
        };
        match handle(&req, &cfg, &mut host) {
            Outcome::Answer(a) => a,
            other => panic!("expected Answer, got {other:?}"),
        }
    };

    // chatCapable: true overrides an embed-like name when labels are empty.
    let ok = run(
        r#"["x-embed"]"#,
        JValue::Arr(vec![JValue::obj([
            ("name", JValue::from("x-embed")),
            ("labels", JValue::Arr(vec![])),
            ("chatCapable", JValue::Bool(true)),
        ])]),
        false,
        true,
    );
    assert_eq!(
        ok.status, 200,
        "x-embed with chatCapable=true should pass: {:?}",
        ok.body
    );

    // chatCapable: false refuses unlabelled non-chat models (#3571).
    let draft = run(
        r#"["dspark-draft"]"#,
        JValue::Arr(vec![JValue::obj([
            ("name", JValue::from("dspark-draft")),
            ("labels", JValue::Arr(vec![])),
            ("chatCapable", JValue::Bool(false)),
        ])]),
        false,
        false,
    );
    assert_eq!(
        draft.status, 400,
        "chatCapable=false should be refused: {:?}",
        draft.body
    );

    // Labels still refuse even when chatCapable: true.
    let labelled = run(
        r#"["x-embed"]"#,
        JValue::Arr(vec![JValue::obj([
            ("name", JValue::from("x-embed")),
            ("labels", JValue::Arr(vec![JValue::from("embeddings")])),
            ("chatCapable", JValue::Bool(true)),
        ])]),
        false,
        false,
    );
    assert_eq!(
        labelled.status, 400,
        "embeddings label should refuse: {:?}",
        labelled.body
    );

    // Absent chatCapable preserves the legacy name fallback.
    let legacy = run(
        r#"["x-embed"]"#,
        JValue::Arr(vec![JValue::obj([
            ("name", JValue::from("x-embed")),
            ("labels", JValue::Arr(vec![])),
        ])]),
        false,
        false,
    );
    assert_eq!(
        legacy.status, 400,
        "absent chatCapable keeps fallback: {:?}",
        legacy.body
    );

    // Explicit system role still refuses even when chatCapable: true.
    let sys = run(
        r#"["sys-one"]"#,
        JValue::Arr(vec![JValue::obj([
            ("name", JValue::from("sys-one")),
            ("labels", JValue::Arr(vec![])),
            ("chatCapable", JValue::Bool(true)),
        ])]),
        true,
        false,
    );
    assert_eq!(sys.status, 400, "system role should refuse: {:?}", sys.body);
}

#[test]
fn pinned_brain_guards_block_delete_section_delete_and_rename_even_on_cold_cache() {
    struct StubHost {
        scan_cache: JValue,
        fresh_scan: Option<Reply>,
        fetches: Vec<Fetch>,
    }
    impl Host for StubHost {
        fn reranker_settings(&mut self) -> Result<(), Thrown> {
            Ok(())
        }
        fn invalidate_model_reads(&mut self) {}
        fn embedding_protection_unknown(&mut self) -> bool {
            false
        }
        fn is_system_model(&mut self, _: &str) -> bool {
            false
        }
        fn is_sidecar_model(&mut self, _: &str) -> Result<bool, Thrown> {
            Ok(false)
        }
        fn is_reranker_model(&mut self, _: &str) -> Result<bool, Thrown> {
            Ok(false)
        }
        fn served_catalogue(&mut self) -> Result<JValue, Thrown> {
            Ok(JValue::Null)
        }
        fn load_refusal(&mut self, _: &str) -> JValue {
            JValue::Null
        }
        fn sweep_hold(&mut self, _: &str) -> Result<(), HoldError> {
            Ok(())
        }
        fn sweep_release(&mut self) {}
        fn sweep_watch(&mut self, _: usize) {}
        fn scan_cache_get(&mut self) -> JValue {
            self.scan_cache.clone()
        }
        fn scan_cache_set(&mut self, body: &JValue) {
            self.scan_cache = body.clone();
        }
        fn scan_cache_clear(&mut self) {
            self.scan_cache = JValue::Undefined;
        }
        fn preset_refusal(&mut self, _: &str, _: &JValue) -> Result<JValue, Thrown> {
            Ok(JValue::Null)
        }
        fn sizing_budget_gib(&mut self) -> JValue {
            JValue::Null
        }
        fn fetch(&mut self, request: &Fetch) -> Option<Reply> {
            self.fetches.push(request.clone());
            if request.method == "GET" && request.url.ends_with("/api/v1/models") {
                return self.fresh_scan.clone();
            }
            Some(Reply {
                ok: true,
                status: 200,
                body: JValue::obj([("ok", JValue::Bool(true))]),
            })
        }
        fn preset_hold(&mut self) -> Result<(), PresetHoldError> {
            Ok(())
        }
        fn preset_reload(&mut self) -> Result<(), Thrown> {
            Ok(())
        }
        fn preset_release(&mut self) {}
        fn reload_presets(&mut self) {}
        fn now_ms(&mut self) -> f64 {
            1_700_000_000_000.0
        }
        fn record_evidence(&mut self, _: &JValue, _: &JValue) {}
        fn unload(&mut self, _: &JValue) -> bool {
            false
        }
        fn clear_role_references(&mut self, _: &JValue) -> Result<JValue, Thrown> {
            Ok(JValue::Arr(Vec::new()))
        }
        fn forget_model_state(&mut self, _: &JValue) -> Result<(), Thrown> {
            Ok(())
        }
    }

    let scan_body = JValue::obj([(
        "models",
        JValue::Arr(vec![
            JValue::obj([
                ("key", JValue::from("k-brain")),
                ("modelId", JValue::from("synthetic-brain")),
                (
                    "sections",
                    JValue::Arr(vec![
                        JValue::from("synthetic-brain"),
                        JValue::from("alt-profile"),
                    ]),
                ),
            ]),
            JValue::obj([
                ("key", JValue::from("k-other")),
                ("modelId", JValue::from("synthetic-other")),
                (
                    "sections",
                    JValue::Arr(vec![JValue::from("synthetic-other")]),
                ),
            ]),
        ]),
    )]);
    let fresh_ok = Some(Reply {
        ok: true,
        status: 200,
        body: scan_body.clone(),
    });
    let cfg_pinned = Config {
        loader_url: Some("http://qa-loader.invalid:8090".into()),
        loader_token: None,
        caps: Caps::default(),
        pinned_brain_model: Some("  synthetic-brain  ".into()),
    };

    // 1. POST models/delete on pinned brain (both warm and cold cache) -> 409 pinned_model_protected.
    for cache in [scan_body.clone(), JValue::Undefined] {
        let mut host = StubHost {
            scan_cache: cache,
            fresh_scan: fresh_ok.clone(),
            fetches: Vec::new(),
        };
        let body = br#"{"models":["k-brain"]}"#;
        let req = Request {
            method: "POST",
            path: "/api/model-manager/models/delete",
            search: "",
            role: "admin",
            body: Some(body),
        };
        let Outcome::Answer(a) = handle(&req, &cfg_pinned, &mut host) else {
            panic!("expected Answer");
        };
        assert_eq!(a.status, 409);
        assert_eq!(a.body.get("code").as_str(), Some("pinned_model_protected"));
        assert_eq!(a.body.get("retryable"), &JValue::Bool(false));
        assert!(
            host.fetches.iter().all(|f| f.method == "GET"),
            "must never forward delete: {:?}",
            host.fetches
        );
    }

    // 2. DELETE sections/:name and POST sections/:name/rename on direct name AND shared-GGUF section on cold cache -> 409.
    for (method, path, body) in [
        (
            "DELETE",
            "/api/model-manager/sections/synthetic-brain",
            None,
        ),
        ("DELETE", "/api/model-manager/sections/alt-profile", None),
        (
            "POST",
            "/api/model-manager/sections/synthetic-brain/rename",
            Some(br#"{"newName":"temp"}"#.as_slice()),
        ),
        (
            "POST",
            "/api/model-manager/sections/alt-profile/rename",
            Some(br#"{"newName":"temp"}"#.as_slice()),
        ),
    ] {
        let mut host = StubHost {
            scan_cache: JValue::Undefined,
            fresh_scan: fresh_ok.clone(),
            fetches: Vec::new(),
        };
        let req = Request {
            method,
            path,
            search: "",
            role: "admin",
            body,
        };
        let Outcome::Answer(a) = handle(&req, &cfg_pinned, &mut host) else {
            panic!("expected Answer");
        };
        assert_eq!(a.status, 409, "{method} {path}: {:?}", a.body);
        assert_eq!(a.body.get("code").as_str(), Some("pinned_model_protected"));
        assert_eq!(a.body.get("retryable"), &JValue::Bool(false));
        assert!(
            host.fetches.iter().all(|f| f.method == "GET"),
            "{method} {path} must not forward mutating request"
        );
    }

    // 3. Cold cache + unreachable model loader fails closed with 409 (never bypasses).
    let mut host = StubHost {
        scan_cache: JValue::Undefined,
        fresh_scan: None,
        fetches: Vec::new(),
    };
    let req = Request {
        method: "DELETE",
        path: "/api/model-manager/sections/alt-profile",
        search: "",
        role: "admin",
        body: None,
    };
    let Outcome::Answer(a) = handle(&req, &cfg_pinned, &mut host) else {
        panic!("expected Answer");
    };
    assert_eq!(a.status, 409);
    assert_eq!(a.body.get("code").as_str(), Some("pinned_model_protected"));
    assert_eq!(a.body.get("retryable"), &JValue::Bool(true));

    // 4. Non-pinned section delete & rename still proceed cleanly (on cold cache after fresh scan).
    let mut host = StubHost {
        scan_cache: JValue::Undefined,
        fresh_scan: fresh_ok.clone(),
        fetches: Vec::new(),
    };
    let req = Request {
        method: "POST",
        path: "/api/model-manager/sections/synthetic-other/rename",
        search: "",
        role: "admin",
        body: Some(br#"{"newName":"renamed-other"}"#),
    };
    let Outcome::Answer(a) = handle(&req, &cfg_pinned, &mut host) else {
        panic!("expected Answer");
    };
    assert_eq!(a.status, 200);
    assert!(host.fetches.iter().any(|f| f.method == "POST"));

    // 5. Unset pinned_brain_model: exact baseline behavior (no extra scan, delete/rename allowed).
    let cfg_unset = Config {
        loader_url: Some("http://qa-loader.invalid:8090".into()),
        loader_token: None,
        caps: Caps::default(),
        pinned_brain_model: None,
    };
    let mut host = StubHost {
        scan_cache: JValue::Undefined,
        fresh_scan: None,
        fetches: Vec::new(),
    };
    let req = Request {
        method: "DELETE",
        path: "/api/model-manager/sections/synthetic-brain",
        search: "",
        role: "admin",
        body: None,
    };
    let Outcome::Answer(a) = handle(&req, &cfg_unset, &mut host) else {
        panic!("expected Answer");
    };
    assert_eq!(a.status, 200);
    assert_eq!(host.fetches.len(), 1);
    assert_eq!(host.fetches[0].method, "DELETE");
}

#[test]
fn non_ok_upstream_preserves_string_error_code() {
    struct CodeHost {
        reply: Reply,
    }
    impl Host for CodeHost {
        fn reranker_settings(&mut self) -> Result<(), Thrown> {
            Ok(())
        }
        fn invalidate_model_reads(&mut self) {}
        fn embedding_protection_unknown(&mut self) -> bool {
            false
        }
        fn is_system_model(&mut self, _: &str) -> bool {
            false
        }
        fn is_sidecar_model(&mut self, _: &str) -> Result<bool, Thrown> {
            Ok(false)
        }
        fn is_reranker_model(&mut self, _: &str) -> Result<bool, Thrown> {
            Ok(false)
        }
        fn served_catalogue(&mut self) -> Result<JValue, Thrown> {
            Ok(JValue::Null)
        }
        fn load_refusal(&mut self, _: &str) -> JValue {
            JValue::Null
        }
        fn sweep_hold(&mut self, _: &str) -> Result<(), HoldError> {
            Ok(())
        }
        fn sweep_release(&mut self) {}
        fn sweep_watch(&mut self, _: usize) {}
        fn scan_cache_get(&mut self) -> JValue {
            JValue::Undefined
        }
        fn scan_cache_set(&mut self, _: &JValue) {}
        fn scan_cache_clear(&mut self) {}
        fn preset_refusal(&mut self, _: &str, _: &JValue) -> Result<JValue, Thrown> {
            Ok(JValue::Null)
        }
        fn sizing_budget_gib(&mut self) -> JValue {
            JValue::Null
        }
        fn fetch(&mut self, _: &Fetch) -> Option<Reply> {
            Some(self.reply.clone())
        }
        fn preset_hold(&mut self) -> Result<(), PresetHoldError> {
            Ok(())
        }
        fn preset_reload(&mut self) -> Result<(), Thrown> {
            Ok(())
        }
        fn preset_release(&mut self) {}
        fn reload_presets(&mut self) {}
        fn now_ms(&mut self) -> f64 {
            1_700_000_000_000.0
        }
        fn record_evidence(&mut self, _: &JValue, _: &JValue) {}
        fn unload(&mut self, _: &JValue) -> bool {
            false
        }
        fn clear_role_references(&mut self, _: &JValue) -> Result<JValue, Thrown> {
            Ok(JValue::Arr(Vec::new()))
        }
        fn forget_model_state(&mut self, _: &JValue) -> Result<(), Thrown> {
            Ok(())
        }
    }

    let cfg = Config {
        loader_url: Some("http://qa-loader.invalid:8090".into()),
        loader_token: None,
        caps: Caps::default(),
        pinned_brain_model: None,
    };
    let req = Request {
        method: "POST",
        path: "/api/model-manager/sections/demo-model/safe-defaults",
        search: "",
        role: "admin",
        body: Some(b"{}"),
    };

    // 1. Non-empty string code preserved alongside error message
    let mut host = CodeHost {
        reply: Reply {
            ok: false,
            status: 409,
            body: JValue::obj([
                ("detail", JValue::from("section was removed by operator")),
                ("code", JValue::from("operator_removed")),
            ]),
        },
    };
    let Outcome::Answer(a) = handle(&req, &cfg, &mut host) else {
        panic!("expected Answer");
    };
    assert_eq!(a.status, 409);
    assert_eq!(
        a.body.get("error").as_str(),
        Some("section was removed by operator")
    );
    assert_eq!(a.body.get("code").as_str(), Some("operator_removed"));

    // 2. Absent code leaves body with only `error`
    let mut host = CodeHost {
        reply: Reply {
            ok: false,
            status: 409,
            body: JValue::obj([("detail", JValue::from("section already exists"))]),
        },
    };
    let Outcome::Answer(a) = handle(&req, &cfg, &mut host) else {
        panic!("expected Answer");
    };
    assert_eq!(a.status, 409);
    assert_eq!(a.body.get("error").as_str(), Some("section already exists"));
    assert!(matches!(a.body.get("code"), JValue::Undefined));

    // 3. Empty or non-string code is dropped
    for bad_code in [
        JValue::from(""),
        JValue::Null,
        JValue::Num(409.0),
        JValue::Bool(true),
    ] {
        let mut host = CodeHost {
            reply: Reply {
                ok: false,
                status: 400,
                body: JValue::obj([("error", JValue::from("bad request")), ("code", bad_code)]),
            },
        };
        let Outcome::Answer(a) = handle(&req, &cfg, &mut host) else {
            panic!("expected Answer");
        };
        assert_eq!(a.status, 400);
        assert_eq!(a.body.get("error").as_str(), Some("bad request"));
        assert!(matches!(a.body.get("code"), JValue::Undefined));
    }
}
