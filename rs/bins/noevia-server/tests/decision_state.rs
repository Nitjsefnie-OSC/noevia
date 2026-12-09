//! The decision runtime state (port queue 10): `DecisionState::describe`, `backend` and
//! `sensitivity_backend` against what Node's decision-settings.cjs answered over the same
//! synthetic settings rows, deployment environments and machine assignments
//! (fixtures/decision-state-oracle.json, written by fixtures/decision-state-oracle.cjs against
//! noevia-core df93c62). Every key in the fixture is synthetic.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use noevia_server::decision_state::{enabled, DecisionEnv, DecisionState, DECISION_MODELS, ENV};
use serde_json::{json, Value};
use server_store::{rusqlite::Connection, Store};

fn store(case: &Value) -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let db = Connection::open(dir.path().join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    if let Some(raw) = case["saved"].as_str() {
        db.execute(
            "INSERT INTO settings(key,value) VALUES('decision:configuration',?1)",
            [raw],
        )
        .unwrap();
    }
    let (d, s) = (&case["decisionMachine"], &case["sensitivityMachine"]);
    if d.is_object() || s.is_object() {
        let mut machines = vec![];
        let mut assignments = json!({});
        for (service, m) in [("decision", d), ("sensitivity", s)] {
            if m.is_object() {
                let id = format!("m-{service}");
                machines.push(json!({"id": id, "name": id, "address": m["address"]}));
                assignments[service] = json!({"machine": id, "port": m["port"]});
            }
        }
        let state = json!({"version": 1, "machines": machines, "assignments": assignments});
        db.execute(
            "INSERT INTO settings(key,value) VALUES('inference:machines',?1)",
            [state.to_string()],
        )
        .unwrap();
    }
    drop(db);
    let store = Store::open(dir.path()).unwrap();
    (dir, store)
}

fn env_of(case: &Value) -> DecisionEnv {
    let env = case["env"].as_object().unwrap();
    DecisionEnv::from_lookup(&|k| env.get(k).and_then(Value::as_str).map(str::to_string))
}

fn backend_json(b: Option<noevia_server::decision_state::Backend>) -> Value {
    b.map_or(Value::Null, |b| {
        let headers: serde_json::Map<String, Value> = b
            .health_headers()
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        json!({"baseUrl": b.base_url, "model": b.model, "wording": b.wording, "healthHeaders": headers})
    })
}

#[test]
fn matches_the_recorded_node_oracle() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/decision-state-oracle.json")).unwrap();
    assert!(cases.len() >= 39);
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let (_dir, store) = store(case);
        let state = DecisionState::new(env_of(case));
        let describe = store
            .read(|r| state.describe(r))
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let describe: Value =
            serde_json::from_str(&js_json::stringify(&describe).unwrap()).unwrap();
        let backend = store.read(|r| state.backend(r)).unwrap();
        let sensitivity = store.read(|r| state.sensitivity_backend(r)).unwrap();
        let expect = &case["expect"];
        assert_eq!(describe, expect["describe"], "{name}: describe");
        assert_eq!(backend_json(backend), expect["backend"], "{name}: backend");
        assert_eq!(
            backend_json(sensitivity),
            expect["sensitivityBackend"],
            "{name}: sensitivityBackend"
        );
    }
}

#[test]
fn a_saved_row_is_read_again_on_every_use() {
    let dir = tempfile::tempdir().unwrap();
    let db = Connection::open(dir.path().join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let store = Store::open(dir.path()).unwrap();
    let state = DecisionState::new(DecisionEnv {
        url: Some("http://10.1.0.5:8040".into()),
        ..Default::default()
    });
    let url = |store: &Store| store.read(|r| state.backend(r)).unwrap().unwrap().base_url;
    assert_eq!(url(&store), "http://10.1.0.5:8040");
    db.execute(
        "INSERT INTO settings(key,value) VALUES('decision:configuration','{\"url\":\"http://10.1.0.7:8040\",\"timeoutMs\":900}')",
        [],
    )
    .unwrap();
    assert_eq!(url(&store), "http://10.1.0.7:8040");
}

#[test]
fn the_switch_is_one_and_the_choosable_models_are_laya_and_kev() {
    assert_eq!(ENV, "NOEVIA_RUST_DECISION_STATE");
    assert!(enabled(Some("1")));
    assert!(!enabled(None) && !enabled(Some("true")) && !enabled(Some("")));
    assert_eq!(DECISION_MODELS, ["laya", "kev-0.8b"]);
}

#[test]
fn laya_api_key_is_host_gated_and_preserves_explicit_sensitivity_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = Connection::open(dir.path().join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let store = Store::open(dir.path()).unwrap();

    let auth_header = |env: DecisionEnv| {
        let state = DecisionState::new(env);
        store
            .read(|r| state.sensitivity_backend(r))
            .unwrap()
            .unwrap()
            .health_headers()
            .iter()
            .find(|(k, _)| k == "Authorization")
            .map(|(_, v)| v.clone())
    };

    // Foreign sensitivity host does not receive LAYA_API_KEY.
    assert_eq!(
        auth_header(DecisionEnv {
            url: Some("http://kev:11435".into()),
            model: Some("kev-0.8b".into()),
            sensitivity_url: Some("http://192.168.1.30:8040".into()),
            laya_api_key: Some("synthetic-local-laya-key".into()),
            ..Default::default()
        }),
        None
    );

    // Explicit COWORK_SENSITIVITY_DECISION_API_KEY is preserved and not overridden by LAYA_API_KEY.
    assert_eq!(
        auth_header(DecisionEnv {
            url: Some("http://kev:11435".into()),
            model: Some("kev-0.8b".into()),
            sensitivity_url: Some("http://192.168.1.30:8040".into()),
            sensitivity_api_key: Some("synthetic-remote-sens-key".into()),
            laya_api_key: Some("synthetic-local-laya-key".into()),
            ..Default::default()
        }),
        Some("Bearer synthetic-remote-sens-key".into())
    );

    // Own laya host receives LAYA_API_KEY when no explicit sensitivity key is set.
    assert_eq!(
        auth_header(DecisionEnv {
            url: Some("http://kev:11435".into()),
            model: Some("kev-0.8b".into()),
            sensitivity_url: Some("http://laya:8040".into()),
            laya_api_key: Some("synthetic-local-laya-key".into()),
            ..Default::default()
        }),
        Some("Bearer synthetic-local-laya-key".into())
    );

    // Same host as COWORK_DECISION_URL receives LAYA_API_KEY.
    assert_eq!(
        auth_header(DecisionEnv {
            url: Some("http://10.250.0.133:11435".into()),
            model: Some("kev-0.8b".into()),
            sensitivity_url: Some("http://10.250.0.133:18040".into()),
            laya_api_key: Some("synthetic-local-laya-key".into()),
            ..Default::default()
        }),
        Some("Bearer synthetic-local-laya-key".into())
    );
}
