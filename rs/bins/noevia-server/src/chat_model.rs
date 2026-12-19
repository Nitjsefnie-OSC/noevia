//! Per-chat model choice (`NOEVIA_FEATURE_PER_CHAT_MODEL`, the `perChatModel` flag, default off).
//!
//! `POST /api/chat` may carry two optional top-level fields, the names and meaning a project uses:
//! `routing` (`"auto"` or `"manual"`) and `model` (a string). The body is authoritative for that
//! turn, and the choice outranks the project's, which outranks the account default.
//!
//! | body | meaning |
//! |---|---|
//! | neither (or both `null`) | [`Choice::Inherit`]: the project's setting, else the account default, as before |
//! | `routing: "auto"` | [`Choice::Auto`]: true Auto, even in a project whose own model is manual |
//! | `model: "x"` (`routing` absent or `"manual"`) | [`Choice::Manual`] with that model |
//!
//! Anything else is [`Invalid`]: an unknown `routing`, a `model` that is not a string (or is empty
//! or longer than [`MODEL_MAX_UNITS`] UTF-16 units), `routing: "manual"` with no model, `routing:
//! "auto"` with a model. It is a 400 with the fixed code [`INVALID_CODE`], never silently ignored.
//! The web sends `model: null` beside `routing: "auto"` when the chat held a model before (the saved
//! chat then drops it, see `server-projects` `chats.rs`); on a turn that `null` means nothing.
//!
//! With the flag off none of this is read: the fields are ignored exactly as before.
//!
//! A turn that goes to Node (a native-prepare defer, or an account the native executor does not run)
//! carries the choice with it: the body is relayed as read (it already holds `routing` / `model`), and
//! a relayed turn to `/internal/chat/turn` also carries the header [`CHOICE_HEADER`]`: 1`, which tells
//! Node (core `rust-chat-turn.cjs` `relayedChoice`) to read those two fields for this turn with the same
//! meaning as here: the chat's choice outranks the project's. Node answers a model it cannot serve
//! itself (409 `chat_model_unavailable` / `chat_model_not_chat`) and an invalid field (400
//! [`INVALID_CODE`], already answered here first). One turn is not relayed: a model that is gone, or
//! that cannot be checked (the engine list is unreadable, or the model folder is not scanned yet), under a
//! routing mode that could send it to a cloud model is answered here with 409 [`UNAVAILABLE_CODE`]
//! (noevia#3556). The header is set only with the flag on, and any
//! copy a client sends is removed, so with the flag off Node reads nothing: today's behaviour.

use axum::body::Body;
use axum::http::{Response, StatusCode};
use js_json::{wtf16, JValue};

use crate::reply;

/// The fixed machine code of a 400 for an invalid `routing` / `model`.
pub const INVALID_CODE: &str = "chat_model_invalid";
/// The fixed machine code of a 409 for a chosen model that is not a chat model (core's `chat_model_not_chat`).
pub const NOT_CHAT_CODE: &str = "chat_model_not_chat";
/// The fixed machine code of a 409 for a chosen model this box no longer serves (core's
/// `chat_model_unavailable`, which the web already translates).
pub const UNAVAILABLE_CODE: &str = "chat_model_unavailable";
/// Its text.
pub const UNAVAILABLE_TEXT: &str =
    "The model picked for this chat is not available. Nothing was sent. Pick Auto or another model.";
/// Its text when whether the model is served cannot be told.
pub const UNVERIFIED_TEXT: &str =
    "The model picked for this chat could not be checked, so nothing was sent. Try again in a moment, or pick Auto or another model.";
/// The request header that tells Node to honour a relayed turn's `routing` / `model` (core
/// `rust-chat-turn.cjs`). Only this front sets it; a client's copy is removed.
pub const CHOICE_HEADER: &str = "x-noevia-chat-choice";
/// Its value.
pub const CHOICE_HEADER_VALUE: &str = "1";
/// The longest `model`, in UTF-16 units (the same bound a saved chat holds).
pub const MODEL_MAX_UNITS: usize = server_projects::chats::CHAT_MODEL_MAX;
/// The 400's text.
pub const INVALID_TEXT: &str =
    "The model choice for this chat is not valid. Pick Auto or a model from the list.";

/// What a turn's body chose for its chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// No choice: the project's setting, else the account default.
    Inherit,
    /// Auto, even where the project holds a manual model.
    Auto,
    /// This model (checked and loaded like a project's manual model).
    Manual(String),
    /// A model of a subscription or provider (`source`, noevia#4074): core's turn, under the project provider's rules.
    Source,
}

/// `source`: whether it names something other than this box, `cli:<row>` or `provider:<row>` (core
/// `chat-model-choice.cjs` `parseSource`, the same test).
fn parse_source(body: &JValue) -> Result<bool, Invalid> {
    match body.get("source") {
        v if v.is_nullish() => Ok(false),
        JValue::Str(s) if s == "local" => Ok(false),
        JValue::Str(s) => s
            .strip_prefix("cli:")
            .or_else(|| s.strip_prefix("provider:"))
            .filter(|row| crate::gateway::row_id_public_ok(row))
            .map(|_| true)
            .ok_or(Invalid),
        _ => Err(Invalid),
    }
}

/// The body's choice is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// Reads the choice from a parsed `POST /api/chat` body (an object).
pub fn parse(body: &JValue) -> Result<Choice, Invalid> {
    let routing = match body.get("routing") {
        v if v.is_nullish() => None,
        JValue::Str(s) if s == "auto" || s == "manual" => Some(s.as_str()),
        _ => return Err(Invalid),
    };
    let model = match body.get("model") {
        v if v.is_nullish() => None,
        JValue::Str(s) if !s.is_empty() && s.encode_utf16().count() <= MODEL_MAX_UNITS => {
            Some(s.as_str())
        }
        _ => return Err(Invalid),
    };
    match body.get("effort") {
        v if v.is_nullish() => {}
        v if chat_prepare::effort::valid_effort(v) => {}
        _ => return Err(Invalid),
    }
    if parse_source(body)? {
        return match (routing, model) {
            (None | Some("manual"), Some(m)) if crate::gateway::provider_model_ok(m) => {
                Ok(Choice::Source)
            }
            _ => Err(Invalid),
        };
    }
    match (routing, model) {
        (None, None) => Ok(Choice::Inherit),
        (Some("auto"), None) => Ok(Choice::Auto),
        (None | Some("manual"), Some(m)) => Ok(Choice::Manual(m.to_owned())),
        _ => Err(Invalid),
    }
}

/// The choice of a raw body that the edge already took as a JSON object; a body that is not parses
/// as no choice (the turn's own checks answer it).
pub fn from_bytes(bytes: &[u8]) -> Result<Choice, Invalid> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(Choice::Inherit);
    };
    match wtf16::parse(text) {
        Ok(body) if body.is_object() => parse(&body),
        _ => Ok(Choice::Inherit),
    }
}

/// Whether the web is told the feature exists: the switch is on. Node honours a choice on every turn
/// it answers (see the header above), so the native chat prepare (`NOEVIA_RUST_CHAT_PREPARE`) is not a
/// condition any more.
pub fn flag_live(switch: bool) -> bool {
    switch
}

/// The `perChatModel` flag in `GET /api/features`: with the switch on, `flags.perChatModel` is
/// `true`. Off, the reply is left exactly as it is (the key is absent, which the web reads as off,
/// as it does from a server that does not know the flag), so the flag is also the rollback.
///
/// The flag is not one of the pinned 24-flag catalog (`server-features`), which mirrors Node's
/// `features.cjs`, so it is added to the reply here and has no admin toggle: the operator sets
/// `NOEVIA_FEATURE_PER_CHAT_MODEL`.
pub fn with_flag(
    enabled: bool,
    method: &str,
    path: &str,
    reply: server_account::Reply,
) -> server_account::Reply {
    with_flag_named(enabled, method, path, "perChatModel", reply)
}

/// Sets `flags.<name> = true` in a 200 `GET /api/features` reply when `enabled` is true.
pub fn with_flag_named(
    enabled: bool,
    method: &str,
    path: &str,
    name: &str,
    reply: server_account::Reply,
) -> server_account::Reply {
    if !enabled {
        return reply;
    }
    set_flag(method, path, name, true, reply)
}

/// Sets `flags.<name> = value` in a 200 `GET /api/features` reply.
pub fn set_flag(
    method: &str,
    path: &str,
    name: &str,
    value: bool,
    reply: server_account::Reply,
) -> server_account::Reply {
    if method != "GET" || path != "/api/features" || reply.status != 200 {
        return reply;
    }
    let Ok(mut doc) = wtf16::parse(&reply.body) else {
        return reply;
    };
    let JValue::Obj(top) = &mut doc else {
        return reply;
    };
    let Some((_, JValue::Obj(flags))) = top.iter_mut().find(|(k, _)| k == "flags") else {
        return reply;
    };
    wtf16::set(flags, name, JValue::Bool(value));
    match wtf16::stringify(&doc) {
        Some(body) => server_account::Reply { body, ..reply },
        None => reply,
    }
}

/// Removes `flags.<name>` from a 200 `GET /api/features` reply.
pub fn drop_flag(
    method: &str,
    path: &str,
    name: &str,
    reply: server_account::Reply,
) -> server_account::Reply {
    if method != "GET" || path != "/api/features" || reply.status != 200 {
        return reply;
    }
    let Ok(mut doc) = wtf16::parse(&reply.body) else {
        return reply;
    };
    let JValue::Obj(top) = &mut doc else {
        return reply;
    };
    let Some((_, JValue::Obj(flags))) = top.iter_mut().find(|(k, _)| k == "flags") else {
        return reply;
    };
    flags.retain(|(k, _)| k != name);
    match wtf16::stringify(&doc) {
        Some(body) => server_account::Reply { body, ..reply },
        None => reply,
    }
}

fn coded(status: StatusCode, error: &str, code: &str) -> Response<Body> {
    let body = wtf16::stringify(&JValue::obj([
        ("error", JValue::from(error)),
        ("code", JValue::from(code)),
    ]))
    .unwrap_or_else(|| "{\"error\":\"Request failed\"}".to_owned());
    reply::json_text(status, body, true)
}

/// 409 `{ error, code: "chat_model_unavailable" }` for a pick that is not relayed.
pub fn held_response(held: crate::chat_prepare_native::HeldPick) -> Response<Body> {
    use crate::chat_prepare_native::HeldPick;
    let text = match held {
        HeldPick::Gone => UNAVAILABLE_TEXT,
        HeldPick::Unverified => UNVERIFIED_TEXT,
    };
    coded(StatusCode::CONFLICT, text, UNAVAILABLE_CODE)
}

/// 400 `{ error, code: "chat_model_invalid" }`.
pub fn invalid_response() -> Response<Body> {
    coded(StatusCode::BAD_REQUEST, INVALID_TEXT, INVALID_CODE)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn choice(body: &str) -> Result<Choice, Invalid> {
        parse(&wtf16::parse(body).unwrap())
    }

    #[test]
    fn no_fields_is_no_choice() {
        assert_eq!(choice("{}"), Ok(Choice::Inherit));
        assert_eq!(
            choice(r#"{"routing":null,"model":null}"#),
            Ok(Choice::Inherit)
        );
    }

    #[test]
    fn auto_manual_and_a_model_alone() {
        assert_eq!(choice(r#"{"routing":"auto"}"#), Ok(Choice::Auto));
        assert_eq!(
            choice(r#"{"routing":"auto","model":null}"#),
            Ok(Choice::Auto)
        );
        assert_eq!(
            choice(r#"{"routing":"manual","model":"m"}"#),
            Ok(Choice::Manual("m".into()))
        );
        assert_eq!(choice(r#"{"model":"m"}"#), Ok(Choice::Manual("m".into())));
    }

    #[test]
    fn anything_else_is_invalid() {
        for body in [
            r#"{"routing":"fast"}"#,
            r#"{"routing":"AUTO"}"#,
            r#"{"routing":1}"#,
            r#"{"routing":true}"#,
            r#"{"routing":{}}"#,
            r#"{"model":5}"#,
            r#"{"model":true}"#,
            r#"{"model":["m"]}"#,
            r#"{"model":""}"#,
            r#"{"routing":"manual"}"#,
            r#"{"routing":"auto","model":"m"}"#,
            r#"{"routing":"manual","model":null}"#,
        ] {
            assert_eq!(choice(body), Err(Invalid), "{body}");
        }
        let long = "m".repeat(MODEL_MAX_UNITS + 1);
        assert_eq!(choice(&format!(r#"{{"model":"{long}"}}"#)), Err(Invalid));
        let fits = "m".repeat(MODEL_MAX_UNITS);
        assert!(choice(&format!(r#"{{"model":"{fits}"}}"#)).is_ok());
    }

    #[test]
    fn a_body_that_is_not_an_object_has_no_choice() {
        assert_eq!(from_bytes(b"[1]"), Ok(Choice::Inherit));
        // noevia#4074: `source` and `effort`.
        for ok in [
            r#"{"source":"provider:p-1","model":"vendor/m:free"}"#,
            r#"{"source":"cli:claude-cli","model":"claude-cli","routing":"manual","effort":"high"}"#,
        ] {
            assert_eq!(choice(ok), Ok(Choice::Source), "{ok}");
        }
        assert_eq!(
            choice(r#"{"source":"local","model":"m","effort":"low"}"#),
            Ok(Choice::Manual("m".into()))
        );
        assert_eq!(choice(r#"{"effort":"default"}"#), Ok(Choice::Inherit));
        for bad in [
            r#"{"source":"provider:p-1"}"#,
            r#"{"source":"p-1","model":"m"}"#,
            r#"{"source":"provider:","model":"m"}"#,
            r#"{"source":"provider:a..b","model":"m"}"#,
            r#"{"source":7,"model":"m"}"#,
            r#"{"source":"provider:p","model":"../x"}"#,
            r#"{"source":"provider:p","model":"m","routing":"auto"}"#,
            r#"{"effort":"medium"}"#,
            r#"{"effort":1}"#,
        ] {
            assert_eq!(choice(bad), Err(Invalid), "{bad}");
        }
        assert_eq!(from_bytes(b"not json"), Ok(Choice::Inherit));
        assert_eq!(from_bytes(&[0xff, 0xfe]), Ok(Choice::Inherit));
        assert_eq!(
            from_bytes(br#"{"routing":"x"}"#),
            Err(Invalid),
            "an object is read"
        );
    }

    fn features_reply(status: u16) -> server_account::Reply {
        server_account::Reply {
            status,
            body: r#"{"flags":{"toolGate":false,"routingModes":true}}"#.to_owned(),
            cookies: vec!["c=1".to_owned()],
            headers: vec![("x".to_owned(), "y".to_owned())],
        }
    }

    #[test]
    fn the_flag_is_added_only_when_on_and_only_to_the_features_reply() {
        let base = features_reply(200);
        // Off: the reply is untouched, byte for byte.
        assert_eq!(with_flag(false, "GET", "/api/features", base.clone()), base);
        // On: only `flags.perChatModel` is added; the rest of the reply stays.
        let on = with_flag(true, "GET", "/api/features", base.clone());
        assert_eq!(
            on.body,
            r#"{"flags":{"toolGate":false,"routingModes":true,"perChatModel":true}}"#
        );
        assert_eq!(
            (on.status, on.cookies, on.headers),
            (200, base.cookies.clone(), base.headers.clone())
        );
        // Another path, another method or an error reply is left alone.
        assert_eq!(
            with_flag(true, "GET", "/api/admin/features", base.clone()),
            base
        );
        assert_eq!(with_flag(true, "POST", "/api/features", base.clone()), base);
        let failed = features_reply(503);
        assert_eq!(
            with_flag(true, "GET", "/api/features", failed.clone()),
            failed
        );
        let odd = server_account::Reply {
            body: "[1]".into(),
            ..base.clone()
        };
        assert_eq!(with_flag(true, "GET", "/api/features", odd.clone()), odd);
    }

    #[test]
    fn the_invalid_refusal_carries_a_fixed_code() {
        assert_eq!(invalid_response().status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn the_flag_needs_only_the_switch() {
        let base = features_reply(200);
        for (switch, shown) in [(true, true), (false, false)] {
            let out = with_flag(flag_live(switch), "GET", "/api/features", base.clone());
            assert_eq!(
                out.body.contains(r#""perChatModel":true"#),
                shown,
                "{switch}"
            );
            if !shown {
                assert_eq!(out, base, "absent means byte for byte today's reply");
            }
        }
    }

    #[test]
    fn workspace_flags_are_published_only_when_offered() {
        let base = features_reply(200);
        // Not configured, or the caller may not open it: the reply is untouched (the key stays absent = off).
        for name in ["workspaceHermes", "workspaceN8n"] {
            assert_eq!(
                with_flag_named(false, "GET", "/api/features", name, base.clone()),
                base
            );
        }
        let on = with_flag_named(true, "GET", "/api/features", "workspaceN8n", base.clone());
        assert!(on.body.contains("\"workspaceN8n\":true"), "{}", on.body);
        assert!(!on.body.contains("workspaceHermes"));
    }

    #[test]
    fn set_flag_publishes_explicit_boolean_only_on_features_200() {
        let base = features_reply(200);
        let out = set_flag("GET", "/api/features", "agents", false, base.clone());
        assert_eq!(
            out.body,
            r#"{"flags":{"toolGate":false,"routingModes":true,"agents":false}}"#
        );
        assert_eq!(
            set_flag("POST", "/api/features", "agents", false, base.clone()),
            base
        );
        assert_eq!(
            set_flag("GET", "/api/admin/features", "agents", false, base.clone()),
            base
        );
        let err = features_reply(503);
        assert_eq!(
            set_flag("GET", "/api/features", "agents", false, err.clone()),
            err
        );
    }
}
