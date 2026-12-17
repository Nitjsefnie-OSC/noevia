#![allow(clippy::indexing_slicing)]
//! Native inference-machine registry. Mutations are committed under the database writer's
//! transaction; network validation is completed before entering that transaction.
use serde_json::{json, Value};

pub const KEY: &str = "inference:machines";
pub const PATH: &str = "/api/models/machines";
pub const SERVICES: &[&str] = &[
    "chatFast",
    "chatSmart",
    "chatCode",
    "chatCreative",
    "vision",
    "decision",
    "sensitivity",
    "embedding",
    "reranker",
    "ocr",
    "documents",
];
pub fn chat(service: &str) -> bool {
    SERVICES[..5].contains(&service)
}
pub fn empty() -> Value {
    json!({"version":1,"machines":[],"assignments":{}})
}
pub fn clean_model(v: &Value) -> Option<String> {
    let s = crate::decision_settings_routes::js_trim(v.as_str()?);
    (!s.is_empty()
        && crate::machine_json::len(s) <= 200
        && !s.chars().any(|c| c < ' ' || c == '\u{7f}'))
    .then(|| s.to_string())
}
pub fn state(raw: Option<&str>) -> Value {
    let Some(s) = raw.and_then(parse_json) else {
        return empty();
    };
    if s["version"].as_f64() != Some(1.0)
        || !s["machines"].is_array()
        || !(s["assignments"].is_object() || s["assignments"].is_array())
        || crate::machine_json::infinity(&s["assignments"]).is_some()
    {
        return empty();
    }
    let machines: Vec<Value> = s["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| {
            m["id"].is_string()
                && !matches!(m["id"].as_str(), Some("local" | "web" | "engine"))
                && m["name"].is_string()
                && m["address"].is_string()
        })
        .map(|m| {
            let mut row = json!({"id":m["id"],"name":m["name"],"address":m["address"]});
            if truthy(&m["unresolved"]) {
                row["unresolved"] = true.into()
            }
            // Switched off by an administrator (S4a); on is the absence of the field.
            if m["enabled"] == false {
                row["enabled"] = false.into()
            }
            row
        })
        .collect();
    let mut assignments = serde_json::Map::new();
    for service in SERVICES {
        let a = &s["assignments"][service];
        if *service == "embedding"
            || !machines.iter().any(|m| m["id"] == a["machine"])
            || !a["port"]
                .as_f64()
                .is_some_and(|n| n.is_finite() && n.fract() == 0.0)
        {
            continue;
        }
        let mut a = a.clone();
        if chat(service) {
            let Some(model) = clean_model(&a["model"]) else {
                continue;
            };
            a["model"] = model.into();
        }
        let mut row = json!({"machine":a["machine"],"port":a["port"]});
        if chat(service) {
            row["model"] = a["model"].clone();
            if a["needsConfirm"] == true {
                row["needsConfirm"] = true.into()
            }
        }
        if *service == "reranker" {
            row["protocol"] = if a["protocol"] == "llamacpp" {
                "llamacpp"
            } else {
                "tei"
            }
            .into()
        }
        assignments.insert(service.to_string(), row);
    }
    let mut out = json!({"version":1,"machines":machines,"assignments":assignments});
    if let Some(wn) = s
        .get("webName")
        .filter(|v| v.is_string())
        .and_then(|v| name(v).ok())
    {
        out["webName"] = Value::String(wn);
    }
    out
}
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        _ => true,
    }
}
pub fn text(v: &Value) -> String {
    if let Some(n) = crate::machine_json::infinity(v) {
        return if n.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .into();
    }
    match crate::machine_json::stand_in(v) {
        Some(crate::machine_json::StandIn::Array { text, .. }) => return text.into(),
        Some(crate::machine_json::StandIn::Object { .. }) => return "[object Object]".into(),
        None => (),
    }
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(","),
        _ => v.to_string(),
    }
}
#[derive(Debug, Clone)]
pub struct Refusal(pub u16, pub Value);
pub fn fail(status: u16, code: &str, message: &str) -> Refusal {
    Refusal(status, json!({"error":message,"code":code}))
}
pub fn name(v: &Value) -> Result<String, Refusal> {
    let s = coerce(v)?
        .split(crate::decision_settings_routes::js_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if s.is_empty()
        || crate::machine_json::len(&s) > 60
        || s.chars().any(|c| c < ' ' || c == '\u{7f}')
    {
        Err(fail(
            400,
            "invalidName",
            "Give the machine a name of up to 60 characters.",
        ))
    } else {
        Ok(s)
    }
}
pub fn port(v: &Value) -> Result<u16, Refusal> {
    let n = if let Some(s) = v.as_str() {
        let s = crate::decision_settings_routes::js_trim(s);
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            None
        } else {
            s.parse::<f64>().ok()
        }
    } else {
        v.as_f64()
    };
    n.filter(|n| n.fract() == 0.0 && *n >= 1.0 && *n <= 65535.0)
        .map(|n| n as u16)
        .ok_or_else(|| {
            fail(
                400,
                "invalidPort",
                "Enter the service’s port, a number from 1 to 65535.",
            )
        })
}
pub fn address(v: &Value) -> Result<String, Refusal> {
    let s = coerce(v)?;
    let s = crate::decision_settings_routes::js_trim(&s);
    if s.is_empty() {
        return Err(fail(
            400,
            "invalidAddress",
            "Enter the machine’s address, for example 192.168.1.20 or pi5.lan.",
        ));
    }
    let s = if s.contains("://") {
        s.to_string()
    } else {
        format!("http://{s}")
    };
    let u = url::Url::parse(&s)
        .map_err(|_| fail(400, "invalidAddress", "That is not a machine address."))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(fail(
            400,
            "invalidAddress",
            "A machine address uses http or https.",
        ));
    }
    if u.port().is_some() {
        return Err(fail(
            400,
            "portInAddress",
            "Leave the port out of the machine address: each service on it has its own port.",
        ));
    }
    if !u.username().is_empty()
        || u.password().is_some_and(|p| !p.is_empty())
        || s.contains(['?', '#'])
        || u.path() != "/"
    {
        return Err(fail(
            400,
            "invalidAddress",
            "A machine address is only http(s) and a host name or IP address.",
        ));
    }
    let base = u.origin().ascii_serialization();
    if crate::decision_settings_routes::parse_service_url(&base, false).is_none() {
        let reason = match u.host() {
            Some(url::Host::Domain(_)) => "not a valid host name".to_string(),
            Some(host) => {
                let ip = match host {
                    url::Host::Ipv4(ip) => Some(std::net::IpAddr::V4(ip)),
                    url::Host::Ipv6(ip) => Some(std::net::IpAddr::V6(ip)),
                    _ => None,
                };
                let host = u.host_str().unwrap_or_default().trim_matches(['[', ']']);
                let why = network_reason(ip);
                format!("{host} is not on this network ({host} is {why})")
            }
            None => "no host".to_string(),
        };
        return Err(fail(
            400,
            "publicAddress",
            &format!("Machines must be on this network (a LAN or Tailscale address): {reason}."),
        ));
    }
    Ok(base)
}
pub fn machine<'a>(s: &'a Value, id: &str) -> Option<&'a Value> {
    s["machines"].as_array()?.iter().find(|m| m["id"] == id)
}
/// Whether an added machine is on (S4a). Only an explicit `false` switches one off. Everything that sends a
/// turn or a run to a machine asks this first; the machine's row, address and assignments are kept either way.
pub fn enabled(m: &Value) -> bool {
    m["enabled"] != false
}
pub fn assignment(s: &Value, service: &str) -> Value {
    s["assignments"]
        .get(service)
        .cloned()
        .unwrap_or_else(|| json!({"machine":"local"}))
}
fn role_service(role: &str) -> Option<&'static str> {
    Some(match role {
        "fast" => "chatFast",
        "smart" => "chatSmart",
        "code" => "chatCode",
        "creative" => "chatCreative",
        "vision" => "vision",
        _ => return None,
    })
}
/// The machine a chat role is assigned to when an administrator has switched that machine off. The role then
/// answers on the local engine, and the turn says so (`machineOff` in its meta frame) instead of looking like a
/// silent move. `None` when the role is not on a machine, or the machine is on.
pub fn switched_off_for(s: &Value, role: &str) -> Option<Value> {
    let a = assignment(s, role_service(role)?);
    let m = machine(s, &text(&a["machine"]))?;
    (!enabled(m)).then(|| json!({"id": m["id"], "name": m["name"]}))
}
/// The address a runtime service (OCR, documents, decision, sensitivity ...) is reached at, or null: not on a
/// machine, or on one that is switched off. Node reads every machine address through this answer.
pub fn url_for(s: &Value, service: &str) -> Value {
    if chat(service) || service == "embedding" {
        return Value::Null;
    }
    let a = assignment(s, service);
    machine(s, &text(&a["machine"]))
        .filter(|m| enabled(m))
        .map(|m| Value::from(format!("{}:{}", text(&m["address"]), a["port"])))
        .unwrap_or(Value::Null)
}
/// Where the reranker answers (`{url, protocol}`), or null while it is local or its machine is switched off.
pub fn rerank_target(s: &Value) -> Value {
    let a = assignment(s, "reranker");
    machine(s, &text(&a["machine"]))
        .filter(|m| enabled(m))
        .map(|m| json!({"url": format!("{}:{}", text(&m["address"]), a["port"]), "protocol": a["protocol"]}))
        .unwrap_or(Value::Null)
}
pub fn target(s: &Value, role: &str) -> Value {
    let Some(service) = role_service(role) else {
        return Value::Null;
    };
    let a = assignment(s, service);
    // A machine that is switched off takes no turns: the role reads as not on a machine.
    let Some(m) = a["machine"]
        .as_str()
        .and_then(|id| machine(s, id))
        .filter(|m| enabled(m))
    else {
        return Value::Null;
    };
    let mut t = json!({"role":role,"service":service,"machine":{"id":m["id"],"name":m["name"],"address":m["address"]},"port":a["port"],"model":a["model"],"baseUrl":format!("{}:{}",m["address"].as_str().unwrap_or_default(),a["port"])});
    if a["needsConfirm"] == true {
        t["needsConfirm"] = true.into()
    }
    t
}
pub fn view(s: &Value) -> Value {
    let on = |id: &str| {
        SERVICES
            .iter()
            .filter(|service| assignment(s, service)["machine"] == id)
            .map(|s| Value::from(*s))
            .collect::<Vec<_>>()
    };
    let mut machines = vec![
        json!({"id":"local","builtIn":true,"name":null,"address":null,"services":on("local")}),
    ];
    for m in s["machines"].as_array().into_iter().flatten() {
        let mut m = m.clone();
        m["services"] = json!(on(m["id"].as_str().unwrap_or_default()));
        // Like the stored row: a machine that is on has no flag, so the list reads as before for every deployment that never uses the switch.
        if !enabled(&m) {
            m["enabled"] = false.into();
        }
        machines.push(m)
    }
    let services = SERVICES
        .iter()
        .map(|id| {
            let mut a = assignment(s, id);
            a["id"] = (*id).into();
            a["mode"] = if chat(id) {
                "chat"
            } else if *id == "embedding" {
                "reindex"
            } else {
                "runtime"
            }
            .into();
            if ["ocr", "documents"].contains(id) {
                a["enabled"] = false.into()
            }
            a
        })
        .collect::<Vec<_>>();
    json!({"machines":machines,"services":services})
}
/// Pure commit half; the caller has validated DNS and remote served models before this call.
/// Every duplicate/use check observes the transaction's current row, including concurrent writes.
pub fn mutate(s: &mut Value, body: &Value, id: &str, unresolved: bool) -> Result<Value, Refusal> {
    let action = body["action"].as_str().unwrap_or_default();
    let unknown = || fail(404, "unknownMachine", "That machine is not on the list.");
    match action {
        "add" | "update" => {
            if action == "update" && coerce(&body["id"])? == "web" {
                let n = name(&body["name"])?;
                let rows = s["machines"].as_array().cloned().unwrap_or_default();
                if rows
                    .iter()
                    .any(|m| text(&m["name"]).to_lowercase() == n.to_lowercase())
                {
                    return Err(fail(
                        409,
                        "duplicateName",
                        "Another machine already has that name.",
                    ));
                }
                s["webName"] = Value::String(n.clone());
                let mut out = view(s);
                out["machine"] =
                    json!({"id":"web","builtIn":true,"kind":"server","name":n,"address":null});
                return Ok(out);
            }
            let old = if action == "update" {
                Some(
                    machine(s, &coerce(&body["id"])?)
                        .ok_or_else(unknown)?
                        .clone(),
                )
            } else {
                None
            };
            let n = if body.get("name").is_none() && old.is_some() {
                text(&old.as_ref().map(|v| v["name"].clone()).unwrap_or_default())
            } else {
                name(&body["name"])?
            };
            let a = if body.get("address").is_none() && old.is_some() {
                text(
                    &old.as_ref()
                        .map(|v| v["address"].clone())
                        .unwrap_or_default(),
                )
            } else {
                address(&body["address"])?
            };
            let rows = s["machines"].as_array().cloned().unwrap_or_default();
            if action == "add" && rows.len() >= 16 {
                return Err(fail(409, "tooMany", "At most 16 machines can be added."));
            }
            let own = old
                .as_ref()
                .map(|m| text(&m["id"]))
                .unwrap_or_else(|| id.into());
            if rows.iter().any(|m| {
                (action == "add" || m["id"] != own)
                    && text(&m["name"]).to_lowercase() == n.to_lowercase()
            }) {
                return Err(fail(
                    409,
                    "duplicateName",
                    "Another machine already has that name.",
                ));
            }
            let moved = old
                .as_ref()
                .is_some_and(|m| !a.eq_ignore_ascii_case(&text(&m["address"])));
            if (action == "add" || moved)
                && rows.iter().any(|m| {
                    (action == "add" || m["id"] != own)
                        && text(&m["address"]).to_lowercase() == a.to_lowercase()
                })
            {
                return Err(fail(
                    409,
                    "duplicateAddress",
                    "Another machine already has that address.",
                ));
            }
            let mut m = json!({"id":own,"name":n,"address":a});
            if unresolved {
                m["unresolved"] = true.into()
            }
            // An edit never turns a switched-off machine back on.
            if old.as_ref().is_some_and(|o| !enabled(o)) {
                m["enabled"] = false.into()
            }
            let mut rows = rows;
            if action == "update" {
                for row in &mut rows {
                    if row["id"] == own {
                        *row = m.clone();
                    }
                }
            } else {
                rows.push(m.clone());
            }
            s["machines"] = rows.into();
            let mut out = view(s);
            out["machine"] = m;
            Ok(out)
        }
        "enable" => {
            let id = coerce(&body["id"])?;
            let Some(on) = body["enabled"].as_bool() else {
                return Err(fail(
                    400,
                    "invalidEnabled",
                    "enabled must be true or false.",
                ));
            };
            if matches!(id.as_str(), "local" | "web" | "engine") {
                return Err(fail(
                    400,
                    "notSwitchable",
                    "This machine is the server itself and cannot be turned off here.",
                ));
            }
            if machine(s, &id).is_none() {
                return Err(unknown());
            }
            // Only the flag changes: the machine's row, address and every assignment stay as they are.
            for row in s["machines"].as_array_mut().into_iter().flatten() {
                if row["id"] == id {
                    if on {
                        if let Some(fields) = row.as_object_mut() {
                            fields.remove("enabled");
                        }
                    } else {
                        row["enabled"] = false.into();
                    }
                }
            }
            let mut out = view(s);
            out["machine"] = machine(s, &id).cloned().unwrap_or(Value::Null);
            out["machine"]["enabled"] = on.into();
            Ok(out)
        }
        "remove" => {
            let id = coerce(&body["id"])?;
            if machine(s, &id).is_none() {
                return Err(unknown());
            }
            let using = SERVICES
                .iter()
                .filter(|service| assignment(s, service)["machine"] == id)
                .collect::<Vec<_>>();
            if !using.is_empty() {
                let mut e = fail(
                    409,
                    "inUse",
                    "Move the services on this machine to another machine before removing it.",
                );
                e.1["services"] = json!(using);
                return Err(e);
            }
            s["machines"] = s["machines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["id"] != id)
                .cloned()
                .collect::<Vec<_>>()
                .into();
            Ok(view(s))
        }
        "assign" => {
            let service = coerce(&body["service"])?;
            if !SERVICES.contains(&service.as_str()) {
                return Err(fail(
                    400,
                    "unknownService",
                    "That is not a part of noevia that can be assigned.",
                ));
            }
            let id = coerce(&body["machine"])?;
            let builtin_reset = id == "local"
                || (chat(&service) && id == "engine")
                || (!chat(&service) && id == "web");
            if !builtin_reset && machine(s, &id).is_none() {
                return Err(unknown());
            }
            if !builtin_reset && machine(s, &id).is_some_and(|m| !enabled(m)) {
                return Err(fail(
                    409,
                    "machineDisabled",
                    "Turn this machine on before giving it a service.",
                ));
            }
            if service == "embedding" {
                return Err(fail(
                    409,
                    "embeddingOff",
                    "Embeddings are not set up, so there is nothing to move.",
                ));
            }
            if builtin_reset {
                if let Some(a) = s["assignments"].as_object_mut() {
                    a.remove(&service);
                }
            } else {
                let p = port(&body["port"])?;
                let mut a = json!({"machine":id,"port":p});
                if chat(&service) {
                    a["model"] = clean_model(&body["model"])
                        .ok_or_else(|| {
                            fail(
                                400,
                                "invalidModel",
                                "Choose the model this machine serves for the role.",
                            )
                        })?
                        .into()
                }
                if service == "reranker" {
                    let protocol = match body.get("protocol") {
                        Some(v) => Value::from(coerce(v)?),
                        None => s["assignments"]["reranker"]["protocol"]
                            .as_str()
                            .unwrap_or("tei")
                            .into(),
                    };
                    if protocol != "tei" && protocol != "llamacpp" {
                        return Err(fail(
                            400,
                            "invalidProtocol",
                            "Choose how the reranker answers: tei or llamacpp.",
                        ));
                    }
                    a["protocol"] = protocol
                }
                s["assignments"][service] = a
            }
            Ok(view(s))
        }
        _ => Err(fail(
            400,
            "invalidAction",
            "action must be one of add, update, remove, assign, tune, tuneAbort",
        )),
    }
}
/// Embedding placement is derived from its active endpoint, never persisted as an assignment.
pub fn embedding(s: &Value, active: &Value, local: Option<&str>) -> Value {
    let Some(raw) = active["baseUrl"].as_str().filter(|s| !s.is_empty()) else {
        return json!({"machine":"local","port":null,"url":null});
    };
    let Ok(url) = url::Url::parse(raw) else {
        return json!({"machine":"other","port":null,"url":raw});
    };
    let address = format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default());
    let port = url.port_or_known_default();
    if let Some(m) = s["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| text(&m["address"]).eq_ignore_ascii_case(&address))
    {
        return json!({"machine":m["id"],"port":port,"url":raw});
    }
    let host = url.host_str().unwrap_or_default();
    let is_local = !host.contains('.')
        || host == "localhost"
        || host.starts_with("127.")
        || host == "[::1]"
        || local
            .and_then(|s| url::Url::parse(s).ok())
            .is_some_and(|local| local.origin() == url.origin());
    json!({"machine":if is_local{"local"}else{"other"},"port":if is_local{None}else{port},"url":raw})
}
pub fn view_with(s: &Value, active: &Value, local: Option<&str>, workers: [bool; 2]) -> Value {
    let mut v = view(s);
    let e = embedding(s, active, local);
    if let Some(services) = v["services"].as_array_mut() {
        for row in services {
            let id = text(&row["id"]);
            if id == "embedding" {
                row["machine"] = e["machine"].clone();
                if e["machine"] != "local" && !e["port"].is_null() {
                    row["port"] = e["port"].clone()
                }
            }
            if id == "ocr" || id == "documents" {
                row["enabled"] = workers[usize::from(id == "documents")].into()
            }
        }
    }
    let services = v["services"].as_array().cloned().unwrap_or_default();
    if let Some(machines) = v["machines"].as_array_mut() {
        for machine in machines {
            machine["services"] = services
                .iter()
                .filter(|service| service["machine"] == machine["id"])
                .map(|service| service["id"].clone())
                .collect::<Vec<_>>()
                .into()
        }
    }
    v
}
pub fn parse_json(text: &str) -> Option<Value> {
    crate::machine_json::parse(text)
}
pub fn encode_json(value: &Value) -> String {
    crate::machine_json::encode(value)
}
/// `String(value)` for a decoded request or saved field, with JavaScript's failures: an object
/// with an own (non-callable) `toString` has no primitive form (TypeError), and the explicit compatibility exception
/// refuses arrays at or above `ARRAY_COERCION_REFUSAL_DEPTH` (Node RangeError classification). Both are a 500 refusal, as the
/// route's catch-all gives them. Recursion only follows the built part of the tree (a few dozen
/// levels); deeper subtrees were reduced to their coercion result when the JSON was read.
pub fn coerce(v: &Value) -> Result<String, Refusal> {
    coerce_level(v, 1)
}
fn coerce_level(v: &Value, level: usize) -> Result<String, Refusal> {
    use crate::machine_json::{stand_in, StandIn, ARRAY_COERCION_REFUSAL_DEPTH};
    let refused = || {
        Refusal(
            500,
            json!({"error":"The inference machines could not be changed."}),
        )
    };
    if let Some(n) = crate::machine_json::infinity(v) {
        return Ok(if n.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .into());
    }
    match stand_in(v) {
        Some(StandIn::Array {
            text,
            height,
            throws,
        }) => {
            return if throws || level - 1 + height >= ARRAY_COERCION_REFUSAL_DEPTH {
                Err(refused())
            } else {
                Ok(text.into())
            };
        }
        Some(StandIn::Object { throws }) => {
            return if throws {
                Err(refused())
            } else {
                Ok("[object Object]".into())
            };
        }
        None => (),
    }
    Ok(match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => js_json::number_to_string(n.as_f64().unwrap_or_default()),
        Value::Bool(b) => b.to_string(),
        Value::Object(o) if o.contains_key("toString") => return Err(refused()),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(_) if level >= crate::machine_json::ARRAY_COERCION_REFUSAL_DEPTH => {
            return Err(refused())
        }
        Value::Array(a) => a
            .iter()
            .map(|item| match item {
                Value::Null => Ok(String::new()),
                item => coerce_level(item, level + 1),
            })
            .collect::<Result<Vec<_>, _>>()?
            .join(","),
    })
}

pub(crate) fn network_reason(ip: Option<std::net::IpAddr>) -> &'static str {
    use std::net::IpAddr;
    match ip {
        Some(IpAddr::V4(ip)) => {
            let [a, b, c, d] = ip.octets();
            if a == 0 {
                "the unspecified address"
            } else if [a, b, c, d] == [169, 254, 169, 254] || [a, b, c, d] == [100, 100, 100, 200] {
                "a cloud metadata address"
            } else if a == 169 && b == 254 {
                "a link-local address"
            } else if a >= 224 {
                if a == 255 && b == 255 {
                    "the broadcast address"
                } else if a < 240 {
                    "a multicast address"
                } else {
                    "a reserved address"
                }
            } else if a == 192 && b == 0 && (c == 0 || c == 2) {
                "a reserved address"
            } else if (a == 198 && b == 51 && c == 100) || (a == 203 && b == 0 && c == 113) {
                "a documentation address"
            } else {
                "a public address"
            }
        }
        Some(IpAddr::V6(ip)) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return network_reason(Some(IpAddr::V4(v4)));
            }
            let h = ip.segments();
            if h == [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254] {
                "a cloud metadata address"
            } else if ip.is_unspecified() {
                "the unspecified address"
            } else if h.iter().take(6).all(|n| *n == 0) {
                "a reserved address"
            } else if h[0] & 0xffc0 == 0xfe80 {
                "a link-local address"
            } else if h[0] & 0xff00 == 0xff00 {
                "a multicast address"
            } else if (h[0] == 0x64 && h[1] == 0xff9b)
                || (h[0] == 0x2001 && (h[1] == 0 || h[1] == 0xdb8))
                || (h[0] == 0x100 && h[1..4].iter().all(|n| *n == 0))
            {
                "a reserved address"
            } else {
                "a public address"
            }
        }
        None => "not an address",
    }
}

// ── Built-in web + engine host identity and MODELHOST merge (noevia-rs#803 / plan 1.3-BE) ────────

/// Validates a host display label: trimmed, 1..=60 chars, no control characters, and never a bare
/// 12-hex-character Docker container ID.
pub fn sanitize_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 60
        || trimmed.chars().any(|c| c < ' ' || c == '\u{7f}')
    {
        return None;
    }
    if trimmed.len() == 12 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_owned())
}

/// noevia-rs#994: the label of the machine the built-in engine runs on, as the inference machines
/// settings show it: the name of the added machine record merged with the engine host, else the
/// deployment's `NOEVIA_ENGINE_NAME`. `None` when neither names it (never an address, never a guess).
pub fn engine_label(state: &Value, id: &HostIdentity) -> Option<String> {
    let merged = id.merged_added_machine_id(state).and_then(|m| {
        machine(state, &m)?
            .get("name")?
            .as_str()
            .and_then(sanitize_hostname)
    });
    merged.or_else(|| id.engine_name_env.clone())
}

/// Detects the web host's default label at startup (`NOEVIA_WEB_NAME` ->
/// `/proc/sys/kernel/hostname` -> `HOSTNAME` -> `"web"`).
pub fn detect_web_hostname_from(
    env: &impl Fn(&str) -> Option<String>,
    proc_hostname: &std::path::Path,
) -> String {
    if let Some(n) = env("NOEVIA_WEB_NAME")
        .as_deref()
        .and_then(sanitize_hostname)
    {
        return n;
    }
    if let Ok(raw) = std::fs::read_to_string(proc_hostname) {
        if raw.len() <= 256 {
            if let Some(n) = sanitize_hostname(&raw) {
                return n;
            }
        }
    }
    env("HOSTNAME")
        .as_deref()
        .and_then(sanitize_hostname)
        .unwrap_or_else(|| "web".to_owned())
}

pub fn detect_web_hostname() -> String {
    detect_web_hostname_from(
        &|k| std::env::var(k).ok(),
        std::path::Path::new("/proc/sys/kernel/hostname"),
    )
}

/// Extracts `(scheme://host, lowercased_host)` from a URL or bare host/IP (e.g. `"10.250.0.133"`,
/// `"http://10.250.0.133:18000/v1"`, `"http://llama:8080/v1"`).
pub fn normalize_host_address(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let u = url::Url::parse(&with_scheme).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    let host = u.host_str()?;
    let base = format!("{}://{host}", u.scheme());
    Some((base, host.to_ascii_lowercase()))
}

/// Extracts the lower-cased URL host (`where`) from a service URL or address.
pub fn host_of_url(raw: &str) -> Option<String> {
    normalize_host_address(raw).map(|(_, h)| h)
}

fn is_web_local_host(host: &str) -> bool {
    !host.contains('.')
        || host == "localhost"
        || host.starts_with("127.")
        || host == "::1"
        || host == "[::1]"
}

/// Deployment environment keys captured at startup for host identity and sidecar address
/// resolution (isolated per `Config` so tests never mutate process env).
#[derive(Debug, Clone, Default)]
pub struct HostIdentityEnv(std::collections::HashMap<String, String>);

impl HostIdentityEnv {
    const KEYS: &'static [&'static str] = &[
        "INFERENCE_BASE_URL",
        "LEMONADE_BASE_URL",
        "NOEVIA_ENGINE_NAME",
        "NOEVIA_ENGINE_ADDRESS",
        "NOEVIA_WEB_NAME",
        "MODEL_LOADER_URL",
        "MODEL_LOADER_TOKEN",
        "OCR_BASE_URL",
        "DOCLING_BASE_URL",
        "EMBEDDING_BASE_URL",
        "EMBEDDING_SERVICE_URL",
        "COWORK_DECISION_URL",
        "COWORK_SENSITIVITY_DECISION_URL",
        "COWORK_DECISION_MODEL",
        "COWORK_SENSITIVITY_DECISION_MODEL",
        "HOSTNAME",
    ];

    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Self {
        let mut map = std::collections::HashMap::new();
        for key in Self::KEYS {
            if let Some(val) = get(key) {
                map.insert((*key).to_owned(), val);
            }
        }
        Self(map)
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

/// Inputs used to split `"local"` into built-in `web` and `engine` hosts, merge the `engine` host
/// with any matching added machine record, and emit explicit `host` and `where` per service row.
#[derive(Debug, Clone, Default)]
pub struct HostIdentity {
    pub web_name: String,
    pub inference_base_url: Option<String>,
    pub engine_name_env: Option<String>,
    pub engine_address_env: Option<String>,
    pub loader_hostname: Option<String>,
    pub effective_urls: std::collections::HashMap<String, Option<String>>,
}

impl HostIdentity {
    /// Returns true if any deployment env or persisted state activates host-identity resolution.
    pub fn env_configured(env: &impl Fn(&str) -> Option<String>, state: &Value) -> bool {
        [
            "INFERENCE_BASE_URL",
            "LEMONADE_BASE_URL",
            "NOEVIA_ENGINE_ADDRESS",
            "NOEVIA_ENGINE_NAME",
            "MODEL_LOADER_URL",
            "NOEVIA_WEB_NAME",
        ]
        .iter()
        .any(|k| env(k).is_some_and(|v| !v.trim().is_empty()))
            || state
                .get("webName")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn from_env(
        env: &impl Fn(&str) -> Option<String>,
        loader_hostname: Option<String>,
        effective_urls: std::collections::HashMap<String, Option<String>>,
    ) -> Self {
        let non_empty = |k: &str| {
            env(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let inference_base_url =
            non_empty("INFERENCE_BASE_URL").or_else(|| non_empty("LEMONADE_BASE_URL"));
        Self {
            web_name: detect_web_hostname_from(
                env,
                std::path::Path::new("/proc/sys/kernel/hostname"),
            ),
            inference_base_url,
            engine_name_env: non_empty("NOEVIA_ENGINE_NAME")
                .as_deref()
                .and_then(sanitize_hostname),
            engine_address_env: non_empty("NOEVIA_ENGINE_ADDRESS"),
            loader_hostname: loader_hostname.as_deref().and_then(sanitize_hostname),
            effective_urls,
        }
    }

    /// Resolves `(engine_base_address, engine_where_host)` from `NOEVIA_ENGINE_ADDRESS` first,
    /// falling back to `INFERENCE_BASE_URL`.
    pub fn resolved_engine_target(&self) -> (Option<String>, Option<String>) {
        if let Some((addr, host)) = self
            .engine_address_env
            .as_deref()
            .and_then(normalize_host_address)
        {
            return (Some(addr), Some(host));
        }
        if let Some((addr, host)) = self
            .inference_base_url
            .as_deref()
            .and_then(normalize_host_address)
        {
            return (Some(addr), Some(host));
        }
        (None, None)
    }

    /// Finds an added machine record whose address host matches the resolved engine host.
    pub fn merged_added_machine_id(&self, state: &Value) -> Option<String> {
        let (_, engine_where) = self.resolved_engine_target();
        let engine_where = engine_where?;
        state["machines"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| {
                m["address"]
                    .as_str()
                    .and_then(host_of_url)
                    .is_some_and(|h| h == engine_where)
            })
            .and_then(|m| m["id"].as_str())
            .map(str::to_owned)
    }
}

/// Returns true when `machine_id` is an added machine currently merged with the built-in engine
/// host (so removing it while chat roles default to the engine is refused with `409 inUse`).
pub fn is_merged_engine_machine(
    state: &Value,
    machine_id: &str,
    env: &impl Fn(&str) -> Option<String>,
) -> bool {
    let id = HostIdentity::from_env(env, None, std::collections::HashMap::new());
    id.merged_added_machine_id(state).as_deref() == Some(machine_id)
}

/// Splits `"local"` in `view` into built-in `web` (`kind:"server"`) and `engine` (`kind:"engine"`)
/// hosts, merges `engine` into any matching added machine record (e.g. MODELHOST), and attaches
/// explicit `host` and `where` fields to every service row.
///
/// Compatible with the engine-view backend addendum (`2026-12-01-engine-view-backend.md`):
/// - `kind: "server"` is emitted on EXACTLY ONE machine (`id: "web"`).
/// - Every registry machine keeps its exact `id` so device readings never drop on id mismatch.
pub fn apply_host_identity(mut view: Value, state: &Value, id: &HostIdentity) -> Value {
    let web_name = state
        .get("webName")
        .and_then(Value::as_str)
        .and_then(sanitize_hostname)
        .unwrap_or_else(|| sanitize_hostname(&id.web_name).unwrap_or_else(|| "web".to_owned()));

    let (engine_addr, engine_where) = id.resolved_engine_target();
    let merged_id = id.merged_added_machine_id(state);
    let engine_host_id = merged_id.clone().unwrap_or_else(|| "engine".to_owned());

    // Standalone engine host display name: prefer model-loader self-reported hostname when
    // reachable, else NOEVIA_ENGINE_NAME, else resolved address host, else "engine".
    let standalone_engine_name = id
        .loader_hostname
        .clone()
        .or_else(|| id.engine_name_env.clone())
        .or_else(|| engine_where.clone())
        .unwrap_or_else(|| "engine".to_owned());

    // Build machines[] without `"local"`:
    // 1. Built-in `web` host (exactly one `kind: "server"` machine).
    let mut machines: Vec<Value> = vec![json!({
        "id": "web",
        "builtIn": true,
        "kind": "server",
        "name": web_name,
        "address": null,
        "services": []
    })];

    // 2. Built-in `engine` host when NOT merged with an added machine record.
    if merged_id.is_none() {
        let mut eng = json!({
            "id": "engine",
            "builtIn": true,
            "kind": "engine",
            "engineHost": true,
            "name": standalone_engine_name,
            "address": engine_addr,
            "services": []
        });
        if let Some(lh) = &id.loader_hostname {
            eng["hostname"] = Value::String(lh.clone());
        }
        machines.push(eng);
    }

    // 3. Added machine records (with the matched MODELHOST record merged as the engine host).
    let added_machines: Vec<Value> = state["machines"].as_array().cloned().unwrap_or_default();
    for m in &added_machines {
        let mut m = m.clone();
        let m_id = m["id"].as_str().unwrap_or_default().to_owned();
        m["kind"] = Value::String("engine".to_owned());
        m["services"] = json!([]);
        if merged_id.as_deref() == Some(m_id.as_str()) {
            m["builtIn"] = Value::Bool(true);
            m["engineHost"] = Value::Bool(true);
            if let Some(lh) = &id.loader_hostname {
                m["hostname"] = Value::String(lh.clone());
            }
        }
        machines.push(m);
    }

    let match_machine_by_host = |url_host: &str| -> Option<String> {
        if let Some(found) = added_machines.iter().find(|m| {
            m["address"]
                .as_str()
                .and_then(host_of_url)
                .is_some_and(|h| h == url_host)
        }) {
            return found["id"].as_str().map(str::to_owned);
        }
        if engine_where.as_deref() == Some(url_host) {
            return Some(engine_host_id.clone());
        }
        None
    };

    let address_host_of = |m_id: &str| -> Option<String> {
        added_machines
            .iter()
            .find(|m| m["id"].as_str() == Some(m_id))
            .and_then(|m| m["address"].as_str())
            .and_then(host_of_url)
    };

    // Resolve explicit `host`, `where`, and `machine` on every service row.
    if let Some(services) = view["services"].as_array_mut() {
        for row in services.iter_mut() {
            let sid = text(&row["id"]);
            let explicit_machine = state["assignments"]
                .get(&sid)
                .and_then(|a| a["machine"].as_str())
                .map(str::to_owned);

            let eff_url = id
                .effective_urls
                .get(&sid)
                .and_then(|o| o.as_deref())
                .or_else(|| row.get("url").and_then(Value::as_str))
                .filter(|u| !u.trim().is_empty())
                .map(str::to_owned);
            let url_host = eff_url.as_deref().and_then(host_of_url);

            let (host, where_host): (String, Option<String>) = if chat(&sid) {
                if let Some(m_id) = explicit_machine {
                    let wh = url_host.or_else(|| address_host_of(&m_id));
                    (m_id, wh)
                } else {
                    let wh = engine_where.clone().or(url_host);
                    (engine_host_id.clone(), wh)
                }
            } else if let Some(m_id) = explicit_machine {
                let wh = url_host.or_else(|| address_host_of(&m_id));
                (m_id, wh)
            } else if let Some(h) = url_host {
                let resolved_host = if let Some(matched) = match_machine_by_host(&h) {
                    matched
                } else if is_web_local_host(&h) {
                    "web".to_owned()
                } else {
                    "other".to_owned()
                };
                (resolved_host, Some(h))
            } else {
                // Unconfigured / no URL: belongs to the web host, with `where: null`.
                ("web".to_owned(), None)
            };

            row["machine"] = Value::String(host.clone());
            row["host"] = Value::String(host);
            row["where"] = where_host.map_or(Value::Null, Value::String);
        }
    }

    // Recompute each machine's `services[]` from the resolved `host` of every service row.
    let services_snapshot = view["services"].as_array().cloned().unwrap_or_default();
    for m in &mut machines {
        let m_id = m["id"].as_str().unwrap_or_default();
        m["services"] = services_snapshot
            .iter()
            .filter(|svc| svc["host"].as_str() == Some(m_id))
            .map(|svc| svc["id"].clone())
            .collect::<Vec<_>>()
            .into();
    }

    view["machines"] = Value::Array(machines);
    view
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod host_identity_tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn merges_engine_with_added_ms02_record_and_emits_host_and_where() {
        let mut s = json!({
            "version": 1,
            "machines": [
                { "id": "m_ms02", "name": "MODELHOST", "address": "http://10.250.0.133" }
            ],
            "assignments": {
                "decision": { "machine": "m_ms02", "port": 11435 },
                "sensitivity": { "machine": "m_ms02", "port": 18040 }
            }
        });
        let raw_view = view_with(
            &s,
            &json!({"baseUrl": "http://10.250.0.133:18080/v1"}),
            Some("http://embed:8080/v1"),
            [true, true],
        );

        let mut urls = HashMap::new();
        urls.insert("decision".into(), Some("http://10.250.0.133:11435".into()));
        urls.insert(
            "sensitivity".into(),
            Some("http://10.250.0.133:18040".into()),
        );
        urls.insert(
            "embedding".into(),
            Some("http://10.250.0.133:18080/v1".into()),
        );
        // Real MODELHOST sidecar addresses vs Apphost-local container addresses:
        urls.insert("reranker".into(), Some("http://10.250.0.133:18091".into()));
        urls.insert("ocr".into(), Some("http://ocr:8030".into()));
        urls.insert("documents".into(), Some("http://docling:8031".into()));

        let id = HostIdentity {
            web_name: "Apphost".into(),
            inference_base_url: Some("http://llama:8080/v1".into()),
            engine_name_env: Some("MODELHOST".into()),
            engine_address_env: Some("10.250.0.133".into()),
            loader_hostname: Some("modelhost".into()),
            effective_urls: urls,
        };

        let out = apply_host_identity(raw_view, &s, &id);
        let machines = out["machines"].as_array().unwrap();
        // Exactly two machines: built-in web (Apphost) + ONE merged MODELHOST (no duplicate "engine" or "local").
        assert_eq!(machines.len(), 2, "{out}");
        assert!(!machines.iter().any(|m| m["id"] == "local"));
        assert!(!machines.iter().any(|m| m["id"] == "engine"));

        // Engine-view addendum: exactly ONE machine with kind:"server".
        let servers: Vec<_> = machines.iter().filter(|m| m["kind"] == "server").collect();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0]["id"], "web");
        assert_eq!(servers[0]["name"], "Apphost");
        assert_eq!(servers[0]["services"], json!(["ocr", "documents"]));

        let modelhost = machines.iter().find(|m| m["id"] == "m_ms02").unwrap();
        assert_eq!(modelhost["name"], "MODELHOST");
        assert_eq!(modelhost["kind"], "engine");
        assert_eq!(modelhost["engineHost"], true);
        assert_eq!(modelhost["hostname"], "modelhost");
        let ms02_svcs: Vec<&str> = modelhost["services"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for expected in [
            "chatFast",
            "chatSmart",
            "chatCode",
            "chatCreative",
            "vision",
            "decision",
            "sensitivity",
            "embedding",
            "reranker",
        ] {
            assert!(
                ms02_svcs.contains(&expected),
                "missing {expected}: {modelhost}"
            );
        }

        let svc = |name: &str| {
            out["services"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == name)
                .unwrap()
        };
        assert_eq!(svc("chatCode")["host"], "m_ms02");
        assert_eq!(svc("chatCode")["where"], "10.250.0.133");
        assert_eq!(svc("reranker")["host"], "m_ms02");
        assert_eq!(svc("reranker")["where"], "10.250.0.133");
        assert_eq!(svc("ocr")["host"], "web");
        assert_eq!(svc("ocr")["where"], "ocr");
        assert_eq!(svc("documents")["host"], "web");
        assert_eq!(svc("documents")["where"], "docling");

        // Editable web label via mutate(action:"update", id:"web")
        mutate(
            &mut s,
            &json!({"action": "update", "id": "web", "name": "Apphost-Main"}),
            "unused",
            false,
        )
        .unwrap();
        let renamed = apply_host_identity(view(&s), &s, &id);
        assert_eq!(renamed["machines"][0]["name"], "Apphost-Main");
    }

    #[test]
    fn standalone_engine_prefers_loader_hostname_then_env_then_address_host() {
        let s = empty();
        let raw = view(&s);

        // 1. Model-loader hostname wins over NOEVIA_ENGINE_NAME
        let with_loader = apply_host_identity(
            raw.clone(),
            &s,
            &HostIdentity {
                web_name: "Apphost".into(),
                inference_base_url: Some("http://llama:8080/v1".into()),
                engine_name_env: Some("EnvName".into()),
                engine_address_env: Some("10.250.0.133".into()),
                loader_hostname: Some("modelhost-from-loader".into()),
                effective_urls: HashMap::new(),
            },
        );
        let eng = with_loader["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "engine")
            .unwrap();
        assert_eq!(eng["name"], "modelhost-from-loader");
        assert_eq!(eng["address"], "http://10.250.0.133");
        assert_eq!(eng["kind"], "engine");

        // 2. Without loader hostname, falls back to NOEVIA_ENGINE_NAME
        let with_env = apply_host_identity(
            raw.clone(),
            &s,
            &HostIdentity {
                web_name: "Apphost".into(),
                inference_base_url: Some("http://llama:8080/v1".into()),
                engine_name_env: Some("MODELHOST".into()),
                engine_address_env: Some("10.250.0.133".into()),
                loader_hostname: None,
                effective_urls: HashMap::new(),
            },
        );
        assert_eq!(with_env["machines"][1]["name"], "MODELHOST");

        // 3. Without either, falls back to address host
        let with_addr = apply_host_identity(
            raw,
            &s,
            &HostIdentity {
                web_name: "Apphost".into(),
                inference_base_url: Some("http://llama:8080/v1".into()),
                engine_name_env: None,
                engine_address_env: None,
                loader_hostname: None,
                effective_urls: HashMap::new(),
            },
        );
        assert_eq!(with_addr["machines"][1]["name"], "llama");
        assert_eq!(with_addr["machines"][1]["address"], "http://llama");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod enabled_tests {
    use super::*;

    fn registry() -> Value {
        json!({
            "version": 1,
            "machines": [{"id": "m1", "name": "Rock", "address": "http://machine-a"}],
            "assignments": {
                "chatSmart": {"machine": "m1", "port": 8080, "model": "synthetic-27b"},
                "ocr": {"machine": "m1", "port": 9}
            }
        })
    }

    fn switch(s: &mut Value, id: &str, on: serde_json::Value) -> Result<Value, Refusal> {
        mutate(
            s,
            &json!({"action": "enable", "id": id, "enabled": on}),
            "x",
            false,
        )
    }

    #[test]
    fn node_gets_no_address_for_a_machine_that_is_off_and_the_turn_can_say_where_it_went() {
        let mut s = registry();
        s["assignments"]["decision"] = json!({"machine": "m1", "port": 8040});
        s["assignments"]["reranker"] = json!({"machine": "m1", "port": 7, "protocol": "tei"});
        assert_eq!(url_for(&s, "ocr"), json!("http://machine-a:9"));
        assert_eq!(url_for(&s, "decision"), json!("http://machine-a:8040"));
        assert_eq!(rerank_target(&s)["url"], json!("http://machine-a:7"));
        assert!(switched_off_for(&s, "smart").is_none());
        switch(&mut s, "m1", json!(false)).unwrap();
        for service in ["ocr", "documents", "decision", "sensitivity"] {
            assert!(url_for(&s, service).is_null(), "{service}");
        }
        assert!(rerank_target(&s).is_null());
        assert_eq!(
            switched_off_for(&s, "smart"),
            Some(json!({"id": "m1", "name": "Rock"}))
        );
        assert!(
            switched_off_for(&s, "fast").is_none(),
            "a role that is not on the machine has nothing to say"
        );
        // Switching on again gives the addresses back, and the assignments were never touched.
        switch(&mut s, "m1", json!(true)).unwrap();
        assert_eq!(url_for(&s, "ocr"), json!("http://machine-a:9"));
        assert!(switched_off_for(&s, "smart").is_none());
    }

    #[test]
    fn a_machine_that_is_off_takes_no_turns_but_keeps_its_row_and_its_assignments() {
        let mut s = registry();
        assert!(!target(&s, "smart").is_null());
        let before = s["assignments"].clone();
        switch(&mut s, "m1", json!(false)).unwrap();
        assert!(
            target(&s, "smart").is_null(),
            "a role on it reads as not on a machine"
        );
        assert_eq!(s["assignments"], before, "assignments are kept");
        assert!(machine(&s, "m1").is_some(), "the row is kept");
        assert_eq!(machine(&s, "m1").unwrap()["address"], "http://machine-a");
        // The registry reads it back off as stored (the state read keeps the flag).
        let stored = state(Some(&encode_json(&s)));
        assert!(target(&stored, "smart").is_null());
        assert_eq!(machine(&stored, "m1").unwrap()["enabled"], false);
        assert_eq!(stored["assignments"], before);
        // Back on: the same row, no flag left behind.
        let mut stored = stored;
        switch(&mut stored, "m1", json!(true)).unwrap();
        assert!(!target(&stored, "smart").is_null());
        assert!(machine(&stored, "m1").unwrap().get("enabled").is_none());
    }

    #[test]
    fn an_edit_never_turns_a_machine_back_on() {
        let mut s = registry();
        switch(&mut s, "m1", json!(false)).unwrap();
        mutate(
            &mut s,
            &json!({"action": "update", "id": "m1", "name": "Rock two", "address": "http://machine-b"}),
            "x",
            false,
        )
        .unwrap();
        assert_eq!(machine(&s, "m1").unwrap()["name"], "Rock two");
        assert!(!enabled(machine(&s, "m1").unwrap()));
    }

    #[test]
    fn only_added_machines_switch_and_enabled_must_be_true_or_false() {
        let mut s = registry();
        for id in ["local", "web", "engine"] {
            let e = switch(&mut s, id, json!(false)).unwrap_err();
            assert_eq!(
                (e.0, e.1["code"].as_str()),
                (400, Some("notSwitchable")),
                "{id}"
            );
        }
        let e = switch(&mut s, "nope", json!(false)).unwrap_err();
        assert_eq!((e.0, e.1["code"].as_str()), (404, Some("unknownMachine")));
        for bad in [json!("no"), json!(0), json!(null)] {
            let e = switch(&mut s, "m1", bad).unwrap_err();
            assert_eq!((e.0, e.1["code"].as_str()), (400, Some("invalidEnabled")));
        }
        let e = mutate(&mut s, &json!({"action": "enable", "id": "m1"}), "x", false).unwrap_err();
        assert_eq!(e.0, 400);
        assert!(enabled(machine(&s, "m1").unwrap()), "nothing changed");
    }

    #[test]
    fn nothing_new_is_given_to_a_machine_that_is_off_but_a_role_can_leave_it() {
        let mut s = registry();
        switch(&mut s, "m1", json!(false)).unwrap();
        let e = mutate(
            &mut s,
            &json!({"action": "assign", "service": "chatFast", "machine": "m1", "port": 8081, "model": "synthetic-flash"}),
            "x",
            false,
        )
        .unwrap_err();
        assert_eq!((e.0, e.1["code"].as_str()), (409, Some("machineDisabled")));
        mutate(
            &mut s,
            &json!({"action": "assign", "service": "chatSmart", "machine": "local"}),
            "x",
            false,
        )
        .unwrap();
        assert!(s["assignments"].get("chatSmart").is_none());
    }

    #[test]
    fn the_view_says_which_machines_are_on() {
        let mut s = registry();
        let on = view(&s);
        assert!(
            on["machines"][0].get("enabled").is_none(),
            "the built-in machine"
        );
        assert!(
            on["machines"][1].get("enabled").is_none(),
            "on has no flag, as before the switch"
        );
        switch(&mut s, "m1", json!(false)).unwrap();
        let off = view(&s);
        assert_eq!(off["machines"][1]["enabled"], false);
        assert_eq!(off["machines"][1]["services"], json!(["chatSmart", "ocr"]));
    }
}
