//! noevia-rs#994 and #995 on the native chat prepare.
//!
//! #995: the native prepare's tool gate (`chat_decision_native::gate_evaluate`) on a follow-up such as
//! "search it up": with the turn's Web chip ON the search tool is required (the model writes the query
//! from the conversation), never prefetched with the query "up"; a full query still prefetches. With
//! the chip OFF nothing new reaches the web: the offer drops the web search box, and the gate's rules
//! are core's.
//!
//! #994: the machine label of the runtime identity block comes from the inference machines settings
//! (`inference_machines::engine_label`), never an address or a guess.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use js_json::JValue;
use noevia_server::chat_decision_native as native;
use noevia_server::inference_machines::{engine_label, HostIdentity};
use serde_json::json;
use std::collections::HashMap;

/// The web search box's search tool as a turn offers it, and one core tool.
const TOOLS: &str = r#"[
  {"type":"function","function":{"name":"tavily_search","description":"Search the web.","parameters":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}}},
  {"type":"function","function":{"name":"current_time","description":"The current date and time.","parameters":{"type":"object","properties":{},"required":[]}}}
]"#;

fn tools(text: &str) -> Vec<JValue> {
    match js_json::wtf16::parse(text).unwrap() {
        JValue::Arr(a) => a,
        _ => unreachable!(),
    }
}

async fn gate_with(message: &str, offered: &[JValue], web_chip: bool) -> Option<JValue> {
    let timeout = JValue::Num(1500.0);
    // No decision service: only the Stage 1 rules decide.
    let cfg = native::GateConfig {
        backend: None,
        timeout_ms: &timeout,
        bias: None,
        web_chip,
        connector_ranks: None,
    };
    native::gate_evaluate(message, offered, &|_: &str| true, &cfg)
        .await
        .expect("the port answers")
        .decision
}

fn mode(d: &Option<JValue>) -> Option<(String, String)> {
    let d = d.as_ref()?;
    Some((
        d.get("tool").as_str()?.to_owned(),
        d.get("mode").as_str()?.to_owned(),
    ))
}

#[tokio::test]
async fn search_it_up_requires_the_search_tool_with_no_prefetch_of_up() {
    let d = gate_with("search it up", &tools(TOOLS), true).await;
    assert_eq!(
        mode(&d),
        Some(("tavily_search".into(), "require".into())),
        "{d:?}"
    );
    assert!(d.unwrap().get("args").is_nullish());
    for m in [
        "figure it out",
        "do your own research",
        "check that",
        "and that?",
    ] {
        let d = gate_with(m, &tools(TOOLS), true).await;
        assert_eq!(
            mode(&d),
            Some(("tavily_search".into(), "require".into())),
            "{m}: {d:?}"
        );
    }
}

#[tokio::test]
async fn a_full_query_still_prefetches_as_before() {
    let m = "search for the newest llama.cpp release notes";
    let on = gate_with(m, &tools(TOOLS), true).await;
    let off = gate_with(m, &tools(TOOLS), false).await;
    assert_eq!(on, off);
    let on = on.unwrap();
    assert_eq!(on.get("mode").as_str(), Some("prefetch"));
    assert_eq!(
        on.get("args").get("query").as_str(),
        Some("the newest llama.cpp release notes")
    );
}

#[tokio::test]
async fn chip_off_adds_no_web_require_or_prefetch() {
    // The offer's rule for a chip-OFF turn: every web egress box is ruled out (noevia-rs#924/#963).
    let ruled_out = chat_prepare::offer::web_egress_off(
        Some(false),
        &JValue::Undefined,
        "search it up",
        &|_, _| false,
    );
    assert!(ruled_out.contains(&chat_prepare::tools_mode::WEB_SEARCH_BOX));
    assert!(!chat_prepare::offer::web_chip_on(
        Some(false),
        &JValue::Undefined
    ));
    // So the turn offers no web tool, and the gate forces nothing on the web.
    let no_web = tools(TOOLS)
        .into_iter()
        .filter(|t| t.get("function").get("name").as_str() != Some("tavily_search"))
        .collect::<Vec<_>>();
    for m in [
        "search it up",
        "figure it out",
        "do your own research",
        "and that?",
    ] {
        assert_eq!(gate_with(m, &no_web, false).await, None, "{m}");
    }
    // And with the chip OFF the rules are core's: a follow-up with no search word forces nothing even
    // where a search tool is offered.
    assert_eq!(gate_with("figure it out", &tools(TOOLS), false).await, None);
}

fn host(engine_address: Option<&str>, engine_name: Option<&str>) -> HostIdentity {
    let mut env = HashMap::new();
    if let Some(a) = engine_address {
        env.insert("NOEVIA_ENGINE_ADDRESS", a.to_string());
    }
    if let Some(n) = engine_name {
        env.insert("NOEVIA_ENGINE_NAME", n.to_string());
    }
    HostIdentity::from_env(&|k| env.get(k).cloned(), None, HashMap::new())
}

#[test]
fn the_machine_label_comes_from_the_machines_settings() {
    let state = json!({"machines":[{"id":"m-1","name":"QA Box","address":"http://10.9.8.7:8080"}]});
    // The added machine merged with the engine host: its name.
    assert_eq!(
        engine_label(
            &state,
            &host(Some("http://10.9.8.7:9000"), Some("env-name"))
        )
        .as_deref(),
        Some("QA Box")
    );
    // Not merged: the deployment's engine name.
    assert_eq!(
        engine_label(
            &state,
            &host(Some("http://10.1.1.1:9000"), Some("env-name"))
        )
        .as_deref(),
        Some("env-name")
    );
    // Nothing names it: no label (never the address).
    assert_eq!(
        engine_label(&state, &host(Some("http://10.1.1.1:9000"), None)),
        None
    );
    assert_eq!(engine_label(&json!({}), &host(None, None)), None);
}

#[test]
fn the_identity_block_states_the_served_model_and_machine() {
    use chat_prepare::identity::{part, Runtime, ServedBy};
    let state = json!({"machines":[{"id":"m-1","name":"QA Box","address":"http://10.9.8.7:8080"}]});
    let label = engine_label(&state, &host(Some("http://10.9.8.7:9000"), None));
    let text = part(&Runtime {
        model: Some("qa-served-model"),
        served_by: ServedBy::Local {
            machine: label.as_deref(),
        },
        tools_offered: true,
        bound_tools: &[],
    });
    assert!(
        text.contains("`qa-served-model`, running locally on the owner's own computer (QA Box)"),
        "{text}"
    );
    assert!(text.contains("without asking for permission"), "{text}");
}
