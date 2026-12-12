//! Per-request sampling overrides on `POST /api/chat` (issue #3797).
//!
//! Narrowly honours top-level `temperature` (0..=2), `top_k` (1..=200 integer), `top_p` (0..=1),
//! and `seed` (`u32`: 0..=4294967295) for that turn only. Precedence:
//! `request > project.sampling > auto preset / models.ini default`.
//! Wrong types or out-of-range values return 400 (`chat_sampling_invalid`). Unknown sampling keys
//! are dropped. Values are never persisted to the project.

use axum::body::Body;
use axum::http::{Response, StatusCode};
use chat_prepare::sampling::{self, Sampling, Source};
use js_json::{wtf16, JValue};

use crate::reply;

/// Machine code for a 400 caused by an invalid per-request sampling parameter.
pub const INVALID_CODE: &str = "chat_sampling_invalid";

/// Validated per-request sampling overrides for a single turn.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RequestSampling {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub seed: Option<u32>,
}

impl RequestSampling {
    /// True when the request supplied no sampling override keys.
    pub fn is_empty(&self) -> bool {
        self.temperature.is_none()
            && self.top_p.is_none()
            && self.top_k.is_none()
            && self.seed.is_none()
    }

    fn has_key(&self, key: &str) -> bool {
        match key {
            "temperature" => self.temperature.is_some(),
            "top_p" => self.top_p.is_some(),
            "top_k" => self.top_k.is_some(),
            "seed" => self.seed.is_some(),
            _ => false,
        }
    }
}

/// Which per-request sampling field failed strict validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    Temperature,
    TopP,
    TopK,
    Seed,
}

impl Invalid {
    pub fn message(self) -> &'static str {
        match self {
            Invalid::Temperature => {
                "Invalid temperature: expected a finite number between 0 and 2."
            }
            Invalid::TopP => "Invalid top_p: expected a finite number between 0 and 1.",
            Invalid::TopK => "Invalid top_k: expected an integer between 1 and 200.",
            Invalid::Seed => "Invalid seed: expected an integer between 0 and 4294967295.",
        }
    }
}

/// Strictly parses and validates top-level `temperature`, `top_p`, `top_k`, and `seed` from a
/// parsed `POST /api/chat` request body. Absent or `null` fields inherit; unknown sampling keys
/// are ignored (dropped).
pub fn parse(body: &JValue) -> Result<RequestSampling, Invalid> {
    if !body.is_object() {
        return Ok(RequestSampling::default());
    }

    let temperature = match body.get("temperature") {
        v if v.is_nullish() => None,
        JValue::Num(n) if n.is_finite() && (0.0..=2.0).contains(n) => {
            Some(if *n == 0.0 { 0.0 } else { *n })
        }
        _ => return Err(Invalid::Temperature),
    };

    let top_p = match body.get("top_p") {
        v if v.is_nullish() => None,
        JValue::Num(n) if n.is_finite() && (0.0..=1.0).contains(n) => {
            Some(if *n == 0.0 { 0.0 } else { *n })
        }
        _ => return Err(Invalid::TopP),
    };

    let top_k = match body.get("top_k") {
        v if v.is_nullish() => None,
        JValue::Num(n) if n.is_finite() && n.fract() == 0.0 && (1.0..=200.0).contains(n) =>
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(*n as u32)
        }
        _ => return Err(Invalid::TopK),
    };

    let seed = match body.get("seed") {
        v if v.is_nullish() => None,
        JValue::Num(n)
            if n.is_finite() && n.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(n) =>
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(*n as u32)
        }
        _ => return Err(Invalid::Seed),
    };

    Ok(RequestSampling {
        temperature,
        top_p,
        top_k,
        seed,
    })
}

fn upsert(params: &mut Vec<(&'static str, f64)>, key: &'static str, value: f64) {
    match params.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => params.push((key, value)),
    }
}

/// Merges validated per-request overrides on top of `sampling::select`'s output.
/// Precedence: request > `project.sampling` > auto preset / `models.ini` default.
pub fn apply(mut base: Sampling, req: &RequestSampling, project_sampling: &JValue) -> Sampling {
    if req.is_empty() {
        return base;
    }

    if let Some(t) = req.temperature {
        upsert(&mut base.params, "temperature", t);
    }
    if let Some(p) = req.top_p {
        upsert(&mut base.params, "top_p", p);
    }
    if let Some(k) = req.top_k {
        upsert(&mut base.params, "top_k", f64::from(k));
    }
    if let Some(s) = req.seed {
        upsert(&mut base.params, "seed", f64::from(s));
    }

    base.source = match base.preset {
        None => Source::Explicit,
        Some(preset) => {
            let proj = sampling::sanitize_explicit(project_sampling).unwrap_or_default();
            let all_explicit = preset
                .params()
                .iter()
                .all(|(k, _)| proj.iter().any(|(pk, _)| pk == k) || req.has_key(k));
            if all_explicit {
                Source::Explicit
            } else {
                Source::Auto
            }
        }
    };

    base
}

/// 400 `{ error, code: "chat_sampling_invalid" }`.
pub fn invalid_response(err: Invalid) -> Response<Body> {
    let body = wtf16::stringify(&JValue::obj([
        ("error", JValue::from(err.message())),
        ("code", JValue::from(INVALID_CODE)),
    ]))
    .unwrap_or_else(|| "{\"error\":\"Request failed\"}".to_owned());
    reply::json_text(StatusCode::BAD_REQUEST, body, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn parse_json(raw: &str) -> Result<RequestSampling, Invalid> {
        let v = wtf16::parse(raw).expect("valid json");
        parse(&v)
    }

    #[test]
    fn parse_accepts_absent_null_and_valid_boundaries() {
        assert_eq!(parse_json("{}").unwrap(), RequestSampling::default());
        assert_eq!(
            parse_json(r#"{"temperature":null,"top_k":null,"top_p":null,"seed":null}"#).unwrap(),
            RequestSampling::default()
        );
        assert_eq!(
            parse_json(r#"{"temperature":0,"top_k":1,"top_p":0,"seed":0}"#).unwrap(),
            RequestSampling {
                temperature: Some(0.0),
                top_p: Some(0.0),
                top_k: Some(1),
                seed: Some(0),
            }
        );
        assert_eq!(
            parse_json(r#"{"temperature":2,"top_k":200,"top_p":1,"seed":4294967295}"#).unwrap(),
            RequestSampling {
                temperature: Some(2.0),
                top_p: Some(1.0),
                top_k: Some(200),
                seed: Some(u32::MAX),
            }
        );
        // -0 normalizes to +0
        let z = parse_json(r#"{"temperature":-0,"top_p":-0,"seed":-0}"#).unwrap();
        assert!(z.temperature.unwrap().is_sign_positive());
        assert!(z.top_p.unwrap().is_sign_positive());
        assert_eq!(z.seed, Some(0));
    }

    #[test]
    fn parse_drops_unknown_sampling_keys() {
        let parsed = parse_json(
            r#"{"temperature":0.4,"min_p":0.05,"repeat_penalty":1.2,"typical_p":0.9,"sampling":{"temperature":1.9}}"#,
        )
        .unwrap();
        assert_eq!(
            parsed,
            RequestSampling {
                temperature: Some(0.4),
                top_p: None,
                top_k: None,
                seed: None,
            }
        );
    }

    #[test]
    fn parse_rejects_wrong_types_and_out_of_range() {
        for raw in [
            r#"{"temperature":-0.01}"#,
            r#"{"temperature":2.01}"#,
            r#"{"temperature":"0"}"#,
            r#"{"temperature":true}"#,
            r#"{"temperature":[]}"#,
            r#"{"temperature":{}}"#,
        ] {
            assert_eq!(parse_json(raw), Err(Invalid::Temperature), "{raw}");
        }
        for raw in [
            r#"{"top_p":-0.01}"#,
            r#"{"top_p":1.01}"#,
            r#"{"top_p":"0.5"}"#,
            r#"{"top_p":false}"#,
        ] {
            assert_eq!(parse_json(raw), Err(Invalid::TopP), "{raw}");
        }
        for raw in [
            r#"{"top_k":0}"#,
            r#"{"top_k":201}"#,
            r#"{"top_k":-1}"#,
            r#"{"top_k":1.5}"#,
            r#"{"top_k":"40"}"#,
            r#"{"top_k":true}"#,
        ] {
            assert_eq!(parse_json(raw), Err(Invalid::TopK), "{raw}");
        }
        for raw in [
            r#"{"seed":-1}"#,
            r#"{"seed":4294967296}"#,
            r#"{"seed":1.5}"#,
            r#"{"seed":"42"}"#,
            r#"{"seed":false}"#,
        ] {
            assert_eq!(parse_json(raw), Err(Invalid::Seed), "{raw}");
        }
    }

    #[test]
    fn apply_enforces_precedence_request_over_project_over_default() {
        let proj = wtf16::parse(r#"{"temperature":0.7,"top_p":0.85,"top_k":40}"#).unwrap();
        let base = sampling::select(Some("fast"), "hi", &proj, true);
        let req = RequestSampling {
            temperature: Some(0.0),
            seed: Some(12345),
            ..Default::default()
        };
        let merged = apply(base, &req, &proj);
        assert_eq!(
            merged.params,
            vec![
                ("temperature", 0.0),
                ("top_p", 0.85),
                ("top_k", 40.0),
                ("seed", 12345.0),
            ]
        );
        assert_eq!(merged.source, Source::Explicit);

        // Request overrides auto preset on a key while preset supplies un-overridden keys.
        let none = JValue::Null;
        let coding = sampling::select(Some("code"), "write code", &none, true);
        let merged_coding = apply(
            coding,
            &RequestSampling {
                temperature: Some(0.0),
                ..Default::default()
            },
            &none,
        );
        assert_eq!(
            merged_coding.params,
            vec![
                ("temperature", 0.0),
                ("top_p", 0.9),
                ("repeat_penalty", 1.05),
            ]
        );
        assert_eq!(merged_coding.source, Source::Auto);

        // General preset + request override moves source from None to Explicit.
        let general = sampling::select(Some("fast"), "hi", &none, true);
        assert_eq!(general.source, Source::None);
        let merged_general = apply(
            general,
            &RequestSampling {
                temperature: Some(0.0),
                seed: Some(7),
                ..Default::default()
            },
            &none,
        );
        assert_eq!(
            merged_general.params,
            vec![("temperature", 0.0), ("seed", 7.0)]
        );
        assert_eq!(merged_general.source, Source::Explicit);
    }
}
