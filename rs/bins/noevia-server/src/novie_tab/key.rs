//! "Add this device" (`POST /api/novie-tab/key`): a passkey her door doesn't know yet gets into the door's own list,
//! confirmed on a device that opens her already (docs/novie-tab.md, "A further device").
//!
//! - The new device needs no unlock, only his session. It makes a passkey against a challenge of this server; the
//!   server checks what comes back with the code Noevia's own passkeys go through, and hands the door the id and the
//!   public key it read there itself. A key that a page merely names goes nowhere.
//! - Nothing of that passkey is kept here, and it signs nobody in to Noevia.
//! - The number is in one answer only, the one to the page that asked. The device that opens her sends what he typed,
//!   and the door compares, counts and decides.

use super::door::{self, Ask, Asked, Code, Event, Id, Number, Purpose, Refusal, Words};
use super::{bad_request, body_of, challenge, need, ok, only, place, Credentials, Him, Pass};
use super::{Reply, Settings};
use crate::{identity, App};
use axum::body::Body;
use axum::http::Response;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// An id no door gives out. A door that can add keys says that such a request is over; an older one doesn't know
/// the question.
const NOBODYS: &str = "k_0000000000000000000000";

/// A text of a passkey, at most 8 KB.
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub(super) struct Short(String);

impl TryFrom<String> for Short {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        (v.len() <= 8192).then_some(Short(v)).ok_or("too long")
    }
}

/// What the browser gives back for a new passkey, and only what is checked here.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Made {
    id: Short,
    #[serde(rename = "rawId")]
    raw_id: Short,
    #[serde(rename = "type")]
    kind: Short,
    response: MadeOf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MadeOf {
    #[serde(rename = "clientDataJSON")]
    client: Short,
    #[serde(rename = "attestationObject")]
    attestation: Short,
}

impl Made {
    fn whole(self) -> Value {
        json!({"id": self.id.0, "rawId": self.raw_id.0, "type": self.kind.0,
            "response": {"clientDataJSON": self.response.client.0, "attestationObject": self.response.attestation.0}})
    }
}

#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    /// Whether her door can add keys at all.
    Can {},
    /// What the browser needs to make a passkey.
    Make {},
    Ask {
        token: Short,
        credential: Made,
        name: Option<String>,
    },
    Wait {
        ask: Id,
    },
    Drop {
        ask: Id,
    },
    Begin {
        ask: Id,
        number: Number,
    },
    Answer {
        ask: Id,
        challenge_id: Id,
        credential: Credentials,
    },
    Refuse {
        ask: Id,
    },
    Noted {
        ask: Id,
    },
}

pub enum Told {
    /// Still waiting: no line in the log.
    Quiet(Response<Body>),
    Said(Reply),
}

pub async fn serve(
    app: &Arc<App>,
    settings: &Settings,
    him: &Him,
    pass: Option<Pass>,
    body: Body,
) -> Told {
    match body_of::<Step>(body).await {
        Ok(Step::Wait { ask }) => match state(settings, "wait", ask).await {
            Ok(Asked::Waiting) => match told(Asked::Waiting) {
                Ok(res) => Told::Quiet(res),
                Err(why) => Told::Said(Err(why)),
            },
            other => Told::Said(other.and_then(told)),
        },
        Ok(step) => Told::Said(answer(app, settings, him, pass, step).await),
        Err(why) => Told::Said(Err(why)),
    }
}

fn told(state: Asked) -> Reply {
    ok(json!({"state": state}))
}

async fn answer(
    app: &Arc<App>,
    settings: &Settings,
    him: &Him,
    pass: Option<Pass>,
    step: Step,
) -> Reply {
    match step {
        Step::Can {} => can(settings).await,
        Step::Make {} => make(app, settings, him).await,
        Step::Ask {
            token,
            credential,
            name,
        } => ask(app, settings, him, token, credential, name).await,
        Step::Wait { ask } => told(state(settings, "wait", ask).await?),
        Step::Drop { ask } => told(state(settings, "drop", ask).await?),
        Step::Begin { ask, number } => {
            let fields = json!({"step": "begin", "pass": need(pass)?.secret(), "ask": ask, "number": number.digits()});
            challenge(app, one(settings, fields).await?, Purpose::AddKey).await
        }
        Step::Answer {
            ask,
            challenge_id,
            credential,
        } => {
            let fields = json!({"step": "answer", "pass": need(pass)?.secret(), "ask": ask,
                "challenge_id": challenge_id, "credential": credential.0});
            match one(settings, fields).await? {
                Event::KeyAdded {
                    ask: which,
                    name,
                    at,
                    count,
                } if which == ask => ok(json!({"name": name, "at": at, "count": count})),
                _ => Err(Refusal::Odd),
            }
        }
        Step::Refuse { ask } => {
            let pass = need(pass)?;
            // His "no" has a place of its own, like Deny.
            let _place = place(&settings.urgent).await?;
            let fields = json!({"step": "refuse", "pass": pass.secret(), "ask": ask});
            match only(door::once(settings, Ask::new("add_key", fields)).await?)? {
                Event::KeyRefused { ask: which } if which == ask => ok(json!({"refused": true})),
                _ => Err(Refusal::Odd),
            }
        }
        Step::Noted { ask } => {
            let fields = json!({"step": "noted", "pass": need(pass)?.secret(), "ask": ask});
            match one(settings, fields).await? {
                Event::KeyNoted { ask: which } if which == ask => ok(json!({"noted": true})),
                _ => Err(Refusal::Odd),
            }
        }
    }
}

/// One request to the door, and its one line.
async fn one(settings: &Settings, fields: Value) -> Result<Event, Refusal> {
    let _place = place(&settings.shorts).await?;
    only(door::once(settings, Ask::new("add_key", fields)).await?)
}

async fn state(settings: &Settings, step: &'static str, ask: Id) -> Result<Asked, Refusal> {
    match one(settings, json!({"step": step, "ask": ask})).await? {
        Event::KeyState { ask: which, state } if which == ask => Ok(state),
        _ => Err(Refusal::Odd),
    }
}

async fn can(settings: &Settings) -> Reply {
    let nobodys = Id::try_from(NOBODYS.to_owned()).map_err(|_| Refusal::Odd)?;
    match state(settings, "wait", nobodys).await {
        Ok(_) => ok(json!({"can": true})),
        Err(Refusal::Door {
            code: Code::BadRequest,
            ..
        }) => ok(json!({"can": false})),
        Err(why) => Err(why),
    }
}

/// The challenges of this route are its own and of this very session: none of a sign-in or of another browser fits.
fn kind(him: &Him) -> String {
    format!("novie-key {}", him.seal)
}

async fn make(app: &Arc<App>, settings: &Settings, him: &Him) -> Reply {
    let (app, account, kind) = (Arc::clone(app), settings.account.clone(), kind(him));
    let made = tokio::task::spawn_blocking(move || {
        let now = identity::now_ms();
        let accounts = app.accounts.account(&app, now)?;
        server_account::other_lock_options(&accounts, &account, &kind, "Novie", now).ok()?
    });
    let (options, token) = made.await.ok().flatten().ok_or(Refusal::Odd)?;
    let options: Value = serde_json::from_str(&options).map_err(|_| Refusal::Odd)?;
    ok(json!({"options": options, "token": token}))
}

async fn ask(
    app: &Arc<App>,
    settings: &Settings,
    him: &Him,
    token: Short,
    made: Made,
    name: Option<String>,
) -> Reply {
    use server_account::OtherLock;
    let name = name.map(|n| String::from(Words::<40>::from(n)));
    let (app, account, kind) = (Arc::clone(app), settings.account.clone(), kind(him));
    let response = made.whole().to_string();
    let checked = tokio::task::spawn_blocking(move || {
        let now = identity::now_ms();
        let accounts = app.accounts.account(&app, now)?;
        server_account::other_lock_verify(&accounts, &account, &kind, &token.0, &response, now).ok()
    });
    let (id, public) = match checked.await.ok().flatten().ok_or(Refusal::Odd)? {
        OtherLock::Key { id, public_key } => (id, URL_SAFE_NO_PAD.encode(public_key)),
        OtherLock::Late => return Err(Refusal::code(Code::ChallengeOver)),
        OtherLock::Wrong => return Err(Refusal::code(Code::TouchRefused)),
    };
    if id.is_empty() {
        return Err(bad_request());
    }
    let mut fields = json!({"step": "ask", "key": {"id": id, "public": public}});
    if let (Some(name), Some(o)) = (
        name.filter(|n| !n.trim().is_empty()),
        fields.as_object_mut(),
    ) {
        o.insert("name".into(), json!(name));
    }
    match one(settings, fields).await? {
        Event::KeyAsked { ask, number, until } => {
            ok(json!({"ask": ask, "number": number.digits(), "until": until}))
        }
        _ => Err(Refusal::Odd),
    }
}
