//! port-22: the auto router's classifier ask (core auto-router.cjs `classifyFastOrSmart` past its
//! rules, with index.cjs `classifierAdmission`) for the native chat prepare.
//!
//! Core reaches it from system-one-router.cjs `classifyWithDetails` through `fallback(message)`:
//! when System One is off, has no backend or no Fast + Smart roles, and when the decision service
//! did not settle the turn (a fallback or a rejected answer). Before this port such a turn deferred
//! (`classify-ask`) and core asked the decision service a second time; now the native prepare asks
//! the classifier itself, once, as core does:
//! 1. admission (`classifierAdmission(roles.fast)`, llama.cpp only, a non-empty model): the load
//!    decision (`modelManager.loadRefusal`, [`crate::model_maint::Maint::load_decision`]) refuses
//!    -> `over-budget`; the engine listing does not answer ok -> `engine-unavailable`; the Fast model
//!    is not a loaded/sleeping row -> `not-resident`; a listing core would throw on -> `admission-error`.
//!    A skip answers Fast with no request and the text-free decision-log entry
//!    `{selected:'fast', fellBack:'classifier-skipped', cause}`.
//! 2. one POST of [`router::classifier_body`] (thinking suppressed) to the default provider's
//!    `/v1/chat/completions`, 20 s for the whole exchange, no redirects, 8 MiB reply cap; a 400 is
//!    sent once more without `chat_template_kwargs`. [`router::role_of`] reads the last answer:
//!    anything but a verdict is Fast (fail open, as core).
//!
//! The call carries the deployment's key as its bearer when this front serves a keyed default row
//! (noevia#2996 R2, `NOEVIA_RUST_CHAT_PROVIDERS` on: chat_provider.rs `default_key_for`), as core
//! sends `headers(defaultProvider)`.
//!
//! Fail closed: a load decision that could not be made (core unreachable), a listing that was not
//! read at all, a Fast role on an Inference machine (deferred earlier as `machines`) or a provider
//! with a key this front does not serve (deferred earlier as `provider-key`) leave the turn to core. Logs carry codes and the
//! verdict only, never the message or the reply.
use crate::chat_decision_native::Unmatched;
use crate::model_maint::node_lease::LoadDecision;
use crate::App;
use chat_prepare::roles::Role;
use chat_prepare::router;
use js_json::{wtf16, JValue};
use std::sync::OnceLock;
use std::time::Duration;

/// auto-router.cjs: the classifier call's `fetchJson` deadline.
pub const CLASSIFIER_TIMEOUT: Duration = Duration::from_millis(20_000);
/// http.cjs `DEFAULT_MAX_RESPONSE_BYTES`.
pub const REPLY_CAP: usize = 8 * 1024 * 1024;

/// What `classifierAdmission` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// `null`: ask the model.
    Proceed,
    /// `{ cause }`: Fast with no request.
    Skip(&'static str),
}

/// The engine listing as `classifierAdmission` reads it (after `loadRefusal` answered null).
pub fn admission_from_listing(listing: &server_stats::compose::Read, model: &str) -> Admission {
    use prompt_framing::json::Value;
    use server_stats::compose::Read;
    match listing {
        // rawModels' fetch threw: listModels throws, admit's catch answers admission-error.
        Read::Rejected => Admission::Skip("admission-error"),
        Read::Done { ok: false, .. } => Admission::Skip("engine-unavailable"),
        Read::Done { ok: true, body } => match body.get("data") {
            // listModels: 'Invalid llama.cpp model listing' throws.
            Some(Value::Arr(rows)) => {
                let resident = rows.iter().any(|r| {
                    crate::model_state_routes::id_of(r).as_deref() == Some(model)
                        && crate::model_state_routes::available(r)
                });
                if resident {
                    Admission::Proceed
                } else {
                    Admission::Skip("not-resident")
                }
            }
            _ => Admission::Skip("admission-error"),
        },
    }
}

/// index.cjs `classifierAdmission(model)` over this front's load decision and engine listing.
async fn admission(app: &App, model: &str) -> Result<Admission, Unmatched> {
    if app.config.sizing.kind() != server_stats::Kind::LlamaCpp || model.is_empty() {
        return Ok(Admission::Proceed);
    }
    match app.config.maint.load_decision(model, None).await {
        LoadDecision::Proceed => {}
        LoadDecision::Refused(_) => return Ok(Admission::Skip("over-budget")),
        // No decision could be made here; core's own loadRefusal would answer: leave it the turn.
        LoadDecision::Unavailable => return Err(Unmatched("classify-admission")),
    }
    let listing = app.config.sizing.listing().await;
    Ok(admission_from_listing(&listing, model))
}

/// The decision-log entry core's `record` writes for a skipped classifier.
pub fn skipped_entry(cause: &str) -> JValue {
    JValue::obj([
        ("selected", JValue::from("fast")),
        ("fellBack", JValue::from("classifier-skipped")),
        ("cause", JValue::from(cause)),
    ])
}

fn client() -> Option<&'static crate::egress::Client> {
    static C: OnceLock<Option<crate::egress::Client>> = OnceLock::new();
    C.get_or_init(|| {
        crate::egress::Client::builder()
            .no_redirects()
            .no_proxy()
            .build()
            .ok()
    })
    .as_ref()
}

/// http.cjs `fetchJson`'s answer: `(ok, status, body)`, `None` when the fetch threw.
async fn fetch_json(
    url: &str,
    body: String,
    bearer: Option<&str>,
    extra_headers: &[(&'static str, reqwest::header::HeaderValue)],
) -> Option<(bool, u16, JValue)> {
    let c = client()?;
    let call = async {
        let mut req = c
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(key) = bearer {
            req = req.header(reqwest::header::AUTHORIZATION, crate::bearer::bearer(key)?);
        }
        for (name, val) in extra_headers {
            req = req.header(*name, val.clone());
        }
        let mut res = req.send().await.ok()?;
        let status = res.status().as_u16();
        let ok = res.status().is_success();
        let mut bytes: Vec<u8> = Vec::new();
        while let Some(chunk) = res.chunk().await.ok()? {
            if bytes.len() + chunk.len() > REPLY_CAP {
                // { ok:false, status, error:'response too large' }
                return Some((false, status, JValue::Undefined));
            }
            bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let parsed = wtf16::parse(&text).unwrap_or(JValue::Str(text));
        Some((ok, status, parsed))
    };
    tokio::time::timeout(CLASSIFIER_TIMEOUT, call)
        .await
        .ok()
        .flatten()
}

/// The classifier call itself (step 2), at `url` (`<provider base>/v1/chat/completions`): the role
/// `classify` answers, and how many requests it sent (1, or 2 after a 400). `bearer`: the deployment
/// key core's `headers(defaultProvider)` would send.
pub async fn ask(
    url: &str,
    model: &JValue,
    message: &str,
    with_code: bool,
    bearer: Option<&str>,
) -> (Role, u8) {
    ask_with_headers(url, model, message, with_code, bearer, &[]).await
}

/// [`ask`] with optional local-gate lane headers (never attached to non-gate origins).
pub async fn ask_with_headers(
    url: &str,
    model: &JValue,
    message: &str,
    with_code: bool,
    bearer: Option<&str>,
    extra_headers: &[(&'static str, reqwest::header::HeaderValue)],
) -> (Role, u8) {
    let Some(first) = fetch_json(
        url,
        router::classifier_body(model, message, true, with_code),
        bearer,
        extra_headers,
    )
    .await
    else {
        eprintln!("[router] classify failed, failing open to fast");
        return (Role::Fast, 1);
    };
    let (mut last, mut sent) = (first, 1u8);
    if router::retry_plainly(&router::Answer {
        ok: last.0,
        status: last.1,
        body: &last.2,
    }) {
        eprintln!("[router] classifier rejected chat_template_kwargs (400), retrying without it");
        sent = 2;
        match fetch_json(
            url,
            router::classifier_body(model, message, false, with_code),
            bearer,
            extra_headers,
        )
        .await
        {
            Some(a) => last = a,
            None => {
                eprintln!("[router] classify failed, failing open to fast");
                return (Role::Fast, sent);
            }
        }
    }
    let answer = router::Answer {
        ok: last.0,
        status: last.1,
        body: &last.2,
    };
    let role = router::role_of(Some(&answer), with_code);
    if answer.ok {
        eprintln!("[router] classifier answered -> {}", role.as_str());
    } else {
        eprintln!("[router] classify failed, failing open to fast");
    }
    (role, sent)
}

/// `autoRouter.classify(message)` past the rules ([`router::Rules::Ask`]): the role, and the
/// decision-log entry core records for a skipped classifier (to be written after any System One
/// route entry of the same turn).
pub async fn classify(
    app: &App,
    base_url: &str,
    roles: &JValue,
    message: &str,
    with_code: bool,
) -> Result<(Role, Option<JValue>), Unmatched> {
    let fast = roles.get("fast");
    // `!model` on the stored value: only a non-empty string is checked (other shapes defer).
    let model = match fast {
        JValue::Str(s) => s.as_str(),
        v if !v.truthy() => "",
        _ => return Err(Unmatched("classify-input")),
    };
    if let Admission::Skip(cause) = admission(app, model).await? {
        eprintln!("[router] classifier skipped ({cause}), rules default to fast");
        return Ok((Role::Fast, Some(skipped_entry(cause))));
    }
    let base = base_url.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    let url = format!("{base}/v1/chat/completions");
    #[cfg(feature = "rust-storage-reads")]
    let bearer = crate::chat_provider::default_key_for(
        app.config.chat_providers == crate::chat_native::ChatProviders::On,
        base_url,
        |k| std::env::var(k).ok(),
    );
    #[cfg(not(feature = "rust-storage-reads"))]
    let bearer: Option<zeroize::Zeroizing<String>> = None;
    // R2-H3: Authenticate local-gate auto-router calls on the user lane; never leak to other origins.
    let gate_headers = local_gate_user_headers(app.config.maint.gate.as_deref(), &url);
    let (role, _) = ask_with_headers(
        &url,
        fast,
        message,
        with_code,
        bearer.as_deref().map(String::as_str),
        &gate_headers,
    )
    .await;
    Ok((role, None))
}

/// Build local-gate user lane headers iff `gate` is configured and `url` shares its exact origin.
pub(crate) fn local_gate_user_headers(
    gate: Option<&crate::model_maint::gate::Gate>,
    url: &str,
) -> Vec<(&'static str, reqwest::header::HeaderValue)> {
    let Some(gate) = gate else {
        return Vec::new();
    };
    if !gate.same_origin(url) {
        return Vec::new();
    }
    let ticket = crate::inference_queue::new_ticket();
    gate.user_lane_headers(&ticket)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_gate_user_headers_only_sent_to_matching_gate_origin() {
        let gate = crate::model_maint::gate::Gate::new("http://127.0.0.1:18000", None)
            .unwrap()
            .with_lane_tokens(Some("synthetic-classifier-user-tok"), None);

        let local =
            local_gate_user_headers(Some(&gate), "http://127.0.0.1:18000/v1/chat/completions");
        assert!(local
            .iter()
            .any(|(k, v)| *k == "x-noevia-class" && v == "user"));
        assert!(local
            .iter()
            .any(|(k, v)| *k == "x-noevia-class-token" && v == "synthetic-classifier-user-tok"));
        assert_eq!(
            local
                .iter()
                .filter(|(k, _)| *k == "x-noevia-client")
                .map(|(_, v)| v.to_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["front"]
        );

        assert!(local_gate_user_headers(
            Some(&gate),
            "https://api.example.invalid/v1/chat/completions"
        )
        .is_empty());
        assert!(
            local_gate_user_headers(Some(&gate), "http://127.0.0.1:19999/v1/chat/completions")
                .is_empty()
        );
        assert!(
            local_gate_user_headers(None, "http://127.0.0.1:18000/v1/chat/completions").is_empty()
        );
    }
}
