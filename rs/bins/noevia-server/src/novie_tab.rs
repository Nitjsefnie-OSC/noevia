//! The Agents tab as a plain chat with Novie (`/api/novie-tab/*`, off unless `NOEVIA_NOVIE_TAB=1`; docs/novie-tab.md).
//!
//! The app holds no key of hers. It holds an SSH key that can do one thing, say a request to her door
//! ([`door`]); the door decides, checks the passkey itself and answers in a fixed list of events.
//!
//! - One account, named in the settings, as an administrator, in a browser's own session, with the same origin and
//!   CSRF checks as every other route. For everybody else the address does not exist: [`knock`] and [`who`] say no
//!   and the request goes on to wherever an unknown address goes. `GET /api/features` tells only that account.
//! - A page never names a chat of hers, a model or anything else of Hermes: the bodies below are the whole of what it
//!   can say, and a field that is not in them is refused before the door is asked.
//! - The unlock lives in an HttpOnly cookie of that browser, tied to the session it was made in, and is given back to
//!   the door at sign-out. The app stores it nowhere.
//! - Nothing said here is kept: no database, no chat list, no title, no search index, no notification. Log lines are
//!   the kind of request, one word for how it went, and milliseconds. Every answer is `no-store`.
//! - The answer is read to its end by a task of its own ([`follow`]). A page that goes away (a locked phone) changes
//!   nothing for her. A page that comes back asks `status` and then `history`; the app keeps no copy to hand out.

pub mod door;
pub mod hear;
mod key;
pub mod things;

use crate::{egress, identity, reply, web_address_routes, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use bytes::Bytes;
use door::{Ask, Choice, Code, Event, Id, Mark, Pass, Picture, Purpose, Refusal};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{json, Value};
use server_auth::{Credential, Creds, Role};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

/// `1` turns it on; unset, empty or `0` is off.
pub const ENABLE_ENV: &str = "NOEVIA_NOVIE_TAB";
/// The one account (its id) that may talk to her here.
pub const ACCOUNT_ENV: &str = "NOEVIA_NOVIE_TAB_ACCOUNT";
/// `<user>@<private address>:<port>` of her door. Never a name.
pub const DOOR_ENV: &str = "NOEVIA_NOVIE_TAB_DOOR";
/// Absolute path of the private key, readable by the app's user only.
pub const KEY_FILE_ENV: &str = "NOEVIA_NOVIE_TAB_KEY_FILE";
/// Absolute path of a file with one line: `novie-door ssh-ed25519 <key>`.
pub const HOST_KEY_FILE_ENV: &str = "NOEVIA_NOVIE_TAB_HOST_KEY_FILE";
/// How long the door may be silent before the line counts as broken (milliseconds, default 45000). Tests shorten it.
pub const SILENCE_ENV: &str = "NOEVIA_NOVIE_TAB_SILENCE_MS";

pub const PREFIX: &str = "/api/novie-tab";
/// The flag in `GET /api/features`, for that one account.
pub const FLAG: &str = "novieTab";
/// The unlock of this browser. Sent only to this file's own routes and to the sign-out.
pub const COOKIE: &str = "noevia_novie_pass";
pub const SIGN_OUT: &str = "/api/auth/logout";

/// The door takes five messages at once; one more may ask and be told so.
const TALKS: usize = 6;
const SHORTS: usize = 8;
/// Her door takes five for one answer; one more may ask and be told so.
const HINTS: usize = 6;
/// Stop, Deny and the lock have places of their own, so that nothing else can be in their way.
const URGENT: usize = 8;
const PLACE: Duration = Duration::from_secs(5);
/// Pictures have places of their own: a page full of them is in nobody's way, and each waits its turn.
const PICTURES: usize = 4;
const PICTURE_PLACE: Duration = Duration::from_secs(30);
/// The largest picture she shows is 5 MB; this is that with some room.
const PICTURE: usize = 6 * 1024 * 1024;
/// The door ends every answer after three hours.
const LONGEST_TALK: Duration = Duration::from_secs(3 * 3600 + 600);
const LONGEST_PASS_S: i64 = 12 * 3600;
const TEXT: usize = 64 * 1024;
/// 64 KiB of text with every byte escaped, and the fields around it.
const BODY: usize = 400 * 1024;
/// `name=&size=&sha256=`, written like a query.
const FILE_HEADER: &str = "x-novie-file";
/// The largest file her door takes, and the most files with one message.
const FILE: u64 = 25 * 1024 * 1024;
const FILES: usize = 10;
/// Files on their way at the same time.
const CARRIES: usize = 3;
/// How long the browser may be silent in the middle of a file; her door waits no longer either.
const BETWEEN: Duration = Duration::from_secs(25);
/// The longest one file may take to arrive over a single connection (matches the door's 10 minute limit).
const LONGEST_FILE: Duration = Duration::from_secs(10 * 60);
/// Events held for a page that is slow. A page further behind than this has gone (a phone asleep in a pocket).
const PAGE_BEHIND: usize = 1024;

/// Everything the operator set.
#[derive(Clone)]
pub struct Settings {
    account: String,
    line: door::Line,
    /// The listening service, when he may speak into the box.
    hear: Option<hear::Hear>,
    silence: Duration,
    talks: Arc<Semaphore>,
    pub(super) shorts: Arc<Semaphore>,
    urgent: Arc<Semaphore>,
    carries: Arc<Semaphore>,
    hints: Arc<Semaphore>,
    pictures: Arc<Semaphore>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("novie_tab::Settings(..)")
    }
}

impl Settings {
    /// `Ok(None)` when off. On but incomplete, the server refuses to start and names the setting.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Option<Settings>, String> {
        let value = |name: &str| get(name).unwrap_or_default().trim().to_owned();
        match value(ENABLE_ENV).as_str() {
            "" | "0" => return Ok(None),
            "1" => {}
            _ => return Err(format!("{ENABLE_ENV}: expected 0, 1 or empty")),
        }
        let account = value(ACCOUNT_ENV);
        if account.is_empty() {
            return Err(format!(
                "{ACCOUNT_ENV}: the account id that may talk to her"
            ));
        }
        let line = line(
            &value,
            [DOOR_ENV, KEY_FILE_ENV, HOST_KEY_FILE_ENV],
            door::HOST_ALIAS,
            get("PATH"),
        )?;
        let hear = hear::Hear::read(&value, &line, get("PATH"))?;
        let silence = match value(SILENCE_ENV).as_str() {
            "" => door::SILENCE,
            v => match v.parse::<u64>() {
                Ok(ms) if (100..=45_000).contains(&ms) => Duration::from_millis(ms),
                _ => return Err(format!("{SILENCE_ENV}: want 100 to 45000 milliseconds")),
            },
        };
        Ok(Some(Settings {
            account,
            line,
            hear,
            silence,
            talks: Arc::new(Semaphore::new(TALKS)),
            shorts: Arc::new(Semaphore::new(SHORTS)),
            urgent: Arc::new(Semaphore::new(URGENT)),
            carries: Arc::new(Semaphore::new(CARRIES)),
            hints: Arc::new(Semaphore::new(HINTS)),
            pictures: Arc::new(Semaphore::new(PICTURES)),
        }))
    }

    /// Whether this is the one account.
    pub fn is_for(&self, account: &str) -> bool {
        self.account == account
    }

    /// Whether there is somewhere to send his voice.
    pub fn hears(&self) -> bool {
        self.hear.is_some()
    }
}

/// Reads the three settings of one [`door::Line`]: the address, the key file and the host key file.
fn line(
    value: &impl Fn(&str) -> String,
    [at_env, key_env, host_env]: [&str; 3],
    alias: &str,
    path: Option<String>,
) -> Result<door::Line, String> {
    let (user, at) = address(&value(at_env))
        .ok_or_else(|| format!("{at_env}: want <user>@<private address>:<port>, no host name"))?;
    let key_file = PathBuf::from(value(key_env));
    let key = start_of(&key_file, 0o077).map_err(|why| format!("{key_env}: {why}"))?;
    if !key.starts_with(b"-----BEGIN OPENSSH PRIVATE KEY-----") {
        return Err(format!("{key_env}: not an OpenSSH private key"));
    }
    let host_key_file = PathBuf::from(value(host_env));
    let host = start_of(&host_key_file, 0o022).map_err(|why| format!("{host_env}: {why}"))?;
    if !one_host_key(&host, alias) {
        return Err(format!(
            "{host_env}: want one line, {alias} ssh-ed25519 <key>"
        ));
    }
    Ok(door::Line {
        user,
        at,
        key_file,
        host_key_file,
        path: path.unwrap_or_else(|| "/usr/bin:/bin".into()),
    })
}

fn address(v: &str) -> Option<(String, SocketAddr)> {
    let (user, at) = v.split_once('@')?;
    let named = user.len() <= 32
        && user.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && user
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    let at: SocketAddr = at.parse().ok()?;
    let at_home = match at.ip() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback(),
    };
    (named && at_home && at.port() != 0).then(|| (user.to_owned(), at))
}

/// The first kilobyte of a plain file that `forbidden` (mode bits) does not open to others. Its path is given to
/// `ssh`, which reads spaces, `%` and `~` in it as something else, so those are refused too.
fn start_of(path: &Path, forbidden: u32) -> Result<zeroize::Zeroizing<Vec<u8>>, &'static str> {
    use std::io::Read;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const UNREADABLE: &str = "cannot read the file";
    let simple = path.to_str().is_some_and(|p| {
        p.starts_with('/')
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    });
    if !simple {
        return Err("must be an absolute path of letters, digits and / . _ -");
    }
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
        .map_err(|_| UNREADABLE)?;
    let meta = file.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() || meta.permissions().mode() & forbidden != 0 {
        return Err(
            "must be a plain file that others can't open (the key 0400, the host key 0444)",
        );
    }
    let mut start = zeroize::Zeroizing::new(Vec::with_capacity(1024));
    file.take(1024)
        .read_to_end(&mut start)
        .map_err(|_| UNREADABLE)?;
    Ok(start)
}

fn one_host_key(file: &[u8], alias: &str) -> bool {
    let Ok(text) = std::str::from_utf8(file) else {
        return false;
    };
    let mut words = text.trim_end_matches('\n').split(' ');
    words.next() == Some(alias)
        && words.next() == Some("ssh-ed25519")
        && words.next().is_some_and(|k| {
            k.len() > 40
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        })
        && words.next().is_none()
}

/// The part that needs only the request: is this for her door? `None` for everything else.
pub fn knock(app: &App, req: &Request<Body>) -> Option<Creds> {
    app.config.novie_tab.as_ref()?;
    let asks = req
        .uri()
        .path()
        .strip_prefix(PREFIX)
        .is_some_and(|rest| rest.starts_with('/'));
    asks.then(|| creds(req.method(), req.headers()))
}

pub fn creds(method: &Method, headers: &HeaderMap) -> Creds {
    Creds::from_headers(
        method.as_str(),
        headers.iter().map(|(k, v)| (k.as_str(), v.as_bytes())),
    )
}

/// The one person who may talk to her here, and what ties an unlock to this very session.
#[derive(Clone)]
pub struct Him {
    seal: String,
}

/// Whether the person behind these credentials is the one, now. Anything unclear is a no.
pub async fn who(app: &Arc<App>, creds: &Creds, path: &str) -> Option<Him> {
    // A write needs the CSRF token and the origin (the gate below); a read must not come from another site either.
    if !matches!(creds.sec_fetch_site.as_deref(), None | Some("same-origin")) {
        return None;
    }
    him(app, creds, path).await
}

/// Opens the microphone for the app's page when the page is his and he may speak to her: one header, on this one answer. Every other answer keeps the
/// header that forbids it. The page can't be framed, and nothing framed in it gets the microphone.
pub async fn page_may_hear(app: &Arc<App>, creds: &Creds, res: &mut Response<Body>) {
    let hears = app.config.novie_tab.as_ref().is_some_and(Settings::hears);
    let page = res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/html"));
    if hears && page && him(app, creds, "/").await.is_some() {
        res.headers_mut().insert(
            "permissions-policy",
            HeaderValue::from_static(reply::PERMISSIONS_POLICY_HEARS),
        );
    }
}

async fn him(app: &Arc<App>, creds: &Creds, path: &str) -> Option<Him> {
    let settings = app.config.novie_tab.as_ref()?;
    let (layer, creds, path) = (Arc::clone(&app.identity), creds.clone(), path.to_owned());
    let asked =
        tokio::task::spawn_blocking(move || layer.gate_current_blocking(&creds, &path)).await;
    let Ok(Ok(it)) = asked else { return None };
    if !settings.is_for(&it.user.id)
        || it.user.role != Role::Admin
        || it.account_role != Role::Admin
    {
        return None;
    }
    let Credential::Session { id_hash, .. } = &it.credential else {
        return None;
    };
    let digest = Sha256::digest(format!("novie-tab\0{id_hash}").as_bytes());
    Some(Him {
        seal: digest.iter().take(8).map(|b| format!("{b:02x}")).collect(),
    })
}

/// A request that goes on as if the address meant nothing leaves his words and the unlock behind: his session may
/// just have run out, and nothing the app passes requests on to is to see them.
pub fn turned_down(req: &mut Request<Body>) {
    *req.body_mut() = Body::empty();
    let headers = req.headers_mut();
    headers.remove(header::CONTENT_LENGTH);
    headers.remove(header::TRANSFER_ENCODING);
    headers.remove(FILE_HEADER);
    let ours = |part: &&str| part.split('=').next().map(str::trim) == Some(COOKIE);
    let kept: Vec<HeaderValue> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| {
            // A line that isn't plain text can't be taken apart, so none of it goes on.
            let parts = line.to_str().ok()?.split(';');
            let rest: Vec<&str> = parts.filter(|part| !ours(part)).map(str::trim).collect();
            HeaderValue::from_str(&rest.join("; ")).ok()
        })
        .filter(|line| !line.is_empty())
        .collect();
    headers.remove(header::COOKIE);
    for line in kept {
        headers.append(header::COOKIE, line);
    }
}

/// The unlock in the cookie, if it was made in this session. After a new sign-in she asks for a touch again.
fn pass_of(creds: &Creds, him: &Him) -> Option<Pass> {
    let cookie = creds.cookie(COOKIE)?;
    let (seal, pass) = cookie.split_once('.')?;
    if seal != him.seal {
        return None;
    }
    Pass::try_from(pass.to_owned()).ok()
}

/// Sets the cookie on the two addresses that need it, or takes it away (`None`: only when he locks or signs out).
/// Never on `/api`: no other route, and nothing the app passes requests on to, gets to see it.
fn put_cookie(res: &mut Response<Body>, value: Option<(&Him, &Pass, i64)>) {
    let (value, age) = match value {
        Some((him, pass, age)) => (format!("{}.{}", him.seal, pass.secret()), age),
        None => (String::new(), 0),
    };
    for path in [PREFIX, SIGN_OUT] {
        let line = format!(
            "{COOKIE}={value}; Path={path}; Max-Age={age}; HttpOnly; Secure; SameSite=Strict"
        );
        if let Ok(mut v) = HeaderValue::from_str(&line) {
            v.set_sensitive(true);
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
enum Unlock {
    Begin {},
    Answer {
        challenge_id: Id,
        credential: Credentials,
    },
    Lock {},
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    message_id: String,
    text: String,
    #[serde(default)]
    files: Vec<Id>,
    /// Not a message of its own but a hint for the answer `run`, which she is giving now.
    #[serde(rename = "while")]
    meanwhile: Option<Meanwhile>,
    run: Option<Id>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Drop {
    files: Vec<Id>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Meanwhile {
    Steer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    run: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    mark: Mark,
    chat: Option<Id>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Begin,
    Answer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    step: Step,
    run: Id,
    request: Id,
    generation: u64,
    choice: Choice,
    challenge_id: Option<Id>,
    credential: Option<Credentials>,
}

/// What the browser's passkey window gave back. The app looks at its shape and passes it on; the door checks it.
#[derive(Deserialize)]
#[serde(try_from = "Value")]
struct Credentials(Value);

impl TryFrom<Value> for Credentials {
    type Error = &'static str;
    fn try_from(v: Value) -> Result<Self, Self::Error> {
        let short = |v: &Value| v.as_str().is_some_and(|s| s.len() <= 4096);
        let or_null = |v: &Value| v.is_null() || short(v);
        let outer = |k: &str, v: &Value| match k {
            "id" | "rawId" | "type" => short(v),
            "response" => v.is_object(),
            "clientExtensionResults" => v.is_object() && v.to_string().len() <= 4096,
            "authenticatorAttachment" => or_null(v),
            _ => false,
        };
        let inner = |k: &str, v: &Value| match k {
            "clientDataJSON" | "authenticatorData" | "signature" => short(v),
            "userHandle" => or_null(v),
            _ => false,
        };
        let all = |v: Option<&Value>, good: &dyn Fn(&str, &Value) -> bool, must: &[&str]| {
            v.and_then(Value::as_object).is_some_and(|o| {
                o.iter().all(|(k, v)| good(k, v)) && must.iter().all(|k| o.contains_key(*k))
            })
        };
        let good = all(Some(&v), &outer, &["id", "rawId", "type", "response"])
            && all(
                v.get("response"),
                &inner,
                &["clientDataJSON", "authenticatorData", "signature"],
            );
        good.then_some(Credentials(v)).ok_or("not a credential")
    }
}

fn is_uuid(v: &str) -> bool {
    v.len() == 36
        && v.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// One request of his. The caller has asked [`knock`] and [`who`].
pub async fn serve(app: &Arc<App>, him: Him, creds: Creds, req: Request<Body>) -> Response<Body> {
    let Some(settings) = app.config.novie_tab.clone() else {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    };
    let pass = pass_of(&creds, &him);
    let (parts, body) = req.into_parts();
    let route = parts.uri.path().strip_prefix(PREFIX).unwrap_or_default();
    let since = Instant::now();
    let (what, answer) = match (parts.method.as_str(), route) {
        ("GET", "/status") => ("status", status(&settings, pass).await),
        ("GET", "/history") => (
            "history",
            history(&settings, pass, parts.uri.query().unwrap_or_default()).await,
        ),
        ("GET", "/picture") => (
            "picture",
            picture(&settings, pass, parts.uri.query().unwrap_or_default()).await,
        ),
        ("GET", "/things") => (
            "things",
            things::list(&settings, pass, parts.uri.query().unwrap_or_default()).await,
        ),
        ("GET", "/thing") => (
            "thing",
            things::get(&settings, pass, parts.uri.query().unwrap_or_default()).await,
        ),
        ("POST", "/thing") => ("thing", things::set(&settings, pass, body).await),
        ("POST", "/unlock") => ("unlock", unlock(app, &settings, &him, pass, body).await),
        ("POST", "/stop") => ("stop", stop(&settings, body).await),
        ("POST", "/drop") => ("drop", drop_files(&settings, pass, body).await),
        ("POST", "/file") => {
            // Not in the address: a file's name can say a lot, and addresses end up in logs.
            let said = parts.headers.get(FILE_HEADER);
            let said = said.and_then(|v| v.to_str().ok()).unwrap_or_default();
            ("file", file(&settings, pass, said, body).await)
        }
        ("POST", "/seen") => ("seen", seen(&settings, pass, body).await),
        ("POST", "/key") => match key::serve(app, &settings, &him, pass, body).await {
            // The new device looks every two seconds: a line for each would bury the others.
            key::Told::Quiet(res) => return res,
            key::Told::Said(answer) => ("key", answer),
        },
        ("POST", "/approval") => ("approval", approval(app, &settings, pass, body).await),
        ("POST", "/hear") if settings.hears() => {
            let answer = hear::serve(app, &settings, pass, &creds, &parts.headers, body).await;
            match answer {
                Ok(res) => ("hear", Ok(res)),
                Err(hear::Not::Door(why)) => ("hear", Err(why)),
                Err(hear::Not::Heard(why)) => {
                    note("hear", why.word(), since);
                    return why.for_page();
                }
            }
        }
        ("POST", "/send") => match send(&settings, pass, body).await {
            Ok(stream) => return stream,
            Err(why) => ("send", Err(why)),
        },
        _ => return reply::error(StatusCode::NOT_FOUND, "Not found", true),
    };
    let how = match &answer {
        Ok(_) => "ok",
        Err(why) => why.word(),
    };
    note(what, how, since);
    // An unlock her door no longer knows stays in the browser: it opens nothing. Taking it away here could take
    // the new one of another tab, unlocked while this answer was under way (noevia#4689).
    match answer {
        Ok(res) => res,
        Err(why) => refuse(&why),
    }
}

/// The kind of request, one word for how it went, how long it took. The types leave no room for more.
fn note(what: &'static str, how: &'static str, since: Instant) {
    eprintln!(
        "[novie-tab] {what} {how} ms={}",
        since.elapsed().as_millis()
    );
}

fn refuse(why: &Refusal) -> Response<Body> {
    let status = match why {
        Refusal::Door { code, .. } => match code {
            Code::BadRequest => StatusCode::BAD_REQUEST,
            Code::BadThing => StatusCode::UNPROCESSABLE_ENTITY,
            Code::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            // Never 401: that would mean the app's own sign-in is over.
            Code::Locked => StatusCode::LOCKED,
            Code::TouchRefused => StatusCode::FORBIDDEN,
            Code::ChallengeOver
            | Code::NotFound
            | Code::ApprovalOver
            | Code::AlreadySent
            | Code::NotRead
            | Code::Busy
            | Code::WrongNumber
            | Code::KeyKnown
            | Code::KeysFull => StatusCode::CONFLICT,
            Code::TooMany => StatusCode::TOO_MANY_REQUESTS,
            Code::Unfinished | Code::FileBroken => StatusCode::CONFLICT,
            Code::NoRoom | Code::NoFolder | Code::Away | Code::DoorFailed => {
                StatusCode::SERVICE_UNAVAILABLE
            }
        },
        Refusal::Lost | Refusal::Update | Refusal::Odd => StatusCode::SERVICE_UNAVAILABLE,
    };
    reply::json(status, &why.for_page(), true)
}

pub(super) type Reply = Result<Response<Body>, Refusal>;

pub(super) fn ok(v: Value) -> Reply {
    Ok(reply::json(StatusCode::OK, &v, true))
}

pub(super) fn bad_request() -> Refusal {
    Refusal::code(Code::BadRequest)
}

async fn body_of<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, Refusal> {
    let read = crate::account_routes::read_body(body, BODY).await;
    let read = read.map_err(|()| bad_request())?;
    if read.over {
        return Err(Refusal::code(Code::TooLarge));
    }
    // serde's own message can quote the input, so it goes no further than here.
    serde_json::from_slice(&read.bytes).map_err(|_| bad_request())
}

pub(super) async fn place(lane: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, Refusal> {
    place_within(lane, PLACE).await
}

async fn place_within(
    lane: &Arc<Semaphore>,
    wait: Duration,
) -> Result<OwnedSemaphorePermit, Refusal> {
    match tokio::time::timeout(wait, Arc::clone(lane).acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        _ => Err(too_many()),
    }
}

fn too_many() -> Refusal {
    Refusal::Door {
        code: Code::TooMany,
        retry_after: Some(5),
        run: None,
        left: None,
    }
}

pub(super) fn need(pass: Option<Pass>) -> Result<Pass, Refusal> {
    pass.ok_or_else(|| Refusal::code(Code::Locked))
}

/// The only answer line of a request that has just one.
pub(super) fn only(events: Vec<Event>) -> Result<Event, Refusal> {
    let mut events = events.into_iter();
    match (events.next(), events.next()) {
        (Some(one), None) => Ok(one),
        _ => Err(Refusal::Odd),
    }
}

/// `pressed` is what he asked for. A door that names another purpose or another site, or sends no 32 bytes, gets no
/// touch.
async fn challenge(app: &Arc<App>, event: Event, pressed: Purpose) -> Reply {
    let app = Arc::clone(app);
    let own = tokio::task::spawn_blocking(move || web_address_routes::own_rp_id(&app)).await;
    let own = own.ok().flatten().ok_or(Refusal::Odd)?;
    match event {
        Event::Challenge {
            challenge_id,
            purpose,
            options,
            expires,
        } if purpose == pressed => {
            let options = options.for_browser(pressed, &own).ok_or(Refusal::Odd)?;
            ok(json!({"challenge_id": challenge_id, "options": options, "expires": expires}))
        }
        _ => Err(Refusal::Odd),
    }
}

async fn status(settings: &Settings, pass: Option<Pass>) -> Reply {
    let _place = place(&settings.shorts).await?;
    let fields = pass.map_or_else(|| json!({}), |p| json!({"pass": p.secret()}));
    let Event::State {
        unlocked,
        until,
        novie,
        wakes,
        runs,
        waiting,
        doing,
        steer,
        added,
        began,
        chat,
        things,
        files,
        approval,
        keys,
    } = only(door::once(settings, Ask::new("status", fields)).await?)?
    else {
        return Err(Refusal::Odd);
    };
    if !unlocked {
        return ok(json!({"unlocked": false}));
    }
    let mut state = json!({"unlocked": true, "until": until, "novie": novie, "wakes": wakes, "runs": runs, "waiting": waiting, "doing": doing.map(|d| d.told()),
        "steer": steer.unwrap_or(false), "added": added.unwrap_or_default(), "chat": chat, "files": files.unwrap_or(false), "approval": approval});
    // Null says that there is none. Without the field nobody knows.
    if let (Some(began), Some(state)) = (began, state.as_object_mut()) {
        state.insert("began".into(), json!(began));
    }
    // An older door has none; then nothing about keys is offered.
    if let (Some(keys), Some(state)) = (keys, state.as_object_mut()) {
        state.insert("keys".into(), json!(keys));
    }
    if let (Some(things), Some(state)) = (things, state.as_object_mut()) {
        state.insert("things".into(), json!(things));
    }
    ok(state)
}

/// He has seen what she began, up to `mark`. Kept by the door, for all his devices.
async fn seen(settings: &Settings, pass: Option<Pass>, body: Body) -> Reply {
    let pass = need(pass)?;
    let Seen { mark, chat } = body_of(body).await?;
    let _place = place(&settings.shorts).await?;
    let fields = match chat {
        Some(chat) => json!({"pass": pass.secret(), "mark": mark, "chat": chat}),
        None => json!({"pass": pass.secret(), "mark": mark}),
    };
    match only(door::once(settings, Ask::new("seen", fields)).await?)? {
        Event::Seen { mark } => ok(json!({"mark": mark})),
        _ => Err(Refusal::Odd),
    }
}

async fn history(settings: &Settings, pass: Option<Pass>, query: &str) -> Reply {
    let pass = need(pass)?;
    let (mut limit, mut before) = (50u64, None);
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "limit" => limit = v.parse().map_err(|_| bad_request())?,
            "before" => before = Some(Id::try_from(v.into_owned()).map_err(|_| bad_request())?),
            _ => return Err(bad_request()),
        }
    }
    if !(1..=100).contains(&limit) {
        return Err(bad_request());
    }
    let _place = place(&settings.shorts).await?;
    let mut fields = json!({"pass": pass.secret(), "limit": limit});
    if let (Some(before), Some(o)) = (before, fields.as_object_mut()) {
        o.insert("before".into(), json!(before));
    }
    let (mut messages, mut end) = (Vec::new(), None);
    for event in door::once(settings, Ask::new("history", fields)).await? {
        match event {
            Event::Message {
                message,
                at,
                who,
                text,
                cut,
                pictures,
                files,
                shown,
                things,
                began,
            } if end.is_none() => {
                let mut m = json!({"message": message, "at": at, "who": who, "text": text, "cut": cut, "pictures": pictures,
                    "files": files.unwrap_or_default(), "shown": shown.unwrap_or_default()});
                if matches!(who, door::Who::Novie) {
                    if let (Some(things), Some(m)) = (
                        things.as_ref().filter(|t| !t.is_empty()),
                        m.as_object_mut(),
                    ) {
                        m.insert("things".into(), json!(things));
                    }
                }
                if let (Some(true), Some(m)) = (began, m.as_object_mut()) {
                    m.insert("began".into(), json!(true));
                }
                messages.push(m);
            }
            Event::Page { older } if end.is_none() => end = Some(older),
            _ => return Err(Refusal::Odd),
        }
    }
    let older = end.ok_or(Refusal::Odd)?;
    ok(json!({"messages": messages, "older": older}))
}

/// What the page says about a file before it sends it.
struct Named {
    name: String,
    size: u64,
    sha256: String,
}

impl Named {
    fn of(said: &str) -> Option<Self> {
        let (mut name, mut size, mut sha256) = (None, None, None);
        for (k, v) in url::form_urlencoded::parse(said.as_bytes()) {
            let taken = match k.as_ref() {
                "name" => name.replace(v.into_owned()).is_some(),
                "size" => size.replace(v.parse().ok()?).is_some(),
                "sha256" => sha256.replace(v.into_owned()).is_some(),
                _ => return None,
            };
            if taken {
                return None;
            }
        }
        let (name, size, sha256) = (name?, size?, sha256?);
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        let bad_char = |c: char| {
            c.is_control()
                || door::is_invisible(c)
                || matches!(c, '/' | '\\' | '\u{2028}' | '\u{2029}')
        };
        let trimmed = name.trim();
        let good = (1..=255).contains(&name.chars().count())
            && !trimmed.is_empty()
            && trimmed != "."
            && !trimmed.contains("..")
            && !name.chars().any(bad_char)
            && size > 0
            && sha256.len() == 64
            && sha256.bytes().all(hex);
        good.then_some(Named { name, size, sha256 })
    }
}

/// One file to her, straight through and in pieces: the app keeps none of it, on no disk and not in memory as a whole.
async fn file(settings: &Settings, pass: Option<Pass>, said: &str, mut body: Body) -> Reply {
    let named = Named::of(said).ok_or_else(bad_request);
    let left = named.as_ref().map_or(FILE, |n| n.size.min(FILE));
    let mut read = 0;
    let done = match named {
        Ok(named) if named.size > FILE => Err(Refusal::code(Code::TooLarge)),
        Ok(named) => carry(settings, pass, named, &mut body, &mut read).await,
        Err(why) => Err(why),
    };
    // A browser that is still sending would take an early answer for a broken line. So the rest is read and dropped,
    // unless the upload itself already stalled or the line broke.
    if should_drain(&done) {
        let rest = async {
            while read < left {
                let Some(Ok(frame)) = body.frame().await else {
                    return;
                };
                read += frame.data_ref().map_or(0, |d| d.len() as u64);
            }
        };
        let _ = tokio::time::timeout(BETWEEN, rest).await;
    }
    ok(json!({"file": done?}))
}

fn should_drain(done: &Result<Id, Refusal>) -> bool {
    !matches!(
        done,
        Err(Refusal::Door {
            code: Code::Unfinished,
            ..
        }) | Err(Refusal::Lost)
    )
}

/// Reads the next non-empty DATA frame within `between` and before `deadline`.
/// Empty DATA frames and non-DATA frames (such as trailers) never reset the wait.
async fn next_data(
    body: &mut Body,
    between: Duration,
    deadline: Instant,
) -> Result<Bytes, Refusal> {
    let cap = (Instant::now() + between).min(deadline);
    loop {
        let now = Instant::now();
        if now >= cap {
            return Err(Refusal::code(Code::Unfinished));
        }
        let next = tokio::time::timeout(cap - now, body.frame()).await;
        let Ok(Some(Ok(frame))) = next else {
            return Err(Refusal::code(Code::Unfinished));
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if data.is_empty() {
            continue;
        }
        return Ok(data);
    }
}

async fn carry(
    settings: &Settings,
    pass: Option<Pass>,
    named: Named,
    body: &mut Body,
    read: &mut u64,
) -> Result<Id, Refusal> {
    let pass = need(pass)?;
    let _place = place(&settings.carries).await?;
    let deadline = Instant::now() + LONGEST_FILE;
    let Named { name, size, sha256 } = named;
    let ask = Ask::new(
        "file",
        json!({"pass": pass.secret(), "name": name, "size": size, "sha256": sha256}),
    );
    let (mut answer, mut say) = door::open_to_say_more(settings, ask).await?;
    // Her door says where to go on: a transfer that broke off isn't begun again.
    let (id, mut have) = match answer.next(door::SHORT).await? {
        Event::File { file, have } if have <= size => (file, have),
        Event::Error {
            code,
            retry_after,
            run,
            left,
        } => {
            return Err(Refusal::Door {
                code,
                retry_after,
                run,
                left,
            })
        }
        _ => return Err(Refusal::Odd),
    };
    let mut held: Vec<u8> = Vec::with_capacity(door::PIECE);
    while have < size {
        if Instant::now() >= deadline {
            return Err(Refusal::code(Code::Unfinished));
        }
        let data = next_data(body, BETWEEN, deadline).await?;
        let from = *read;
        *read += data.len() as u64;
        if *read > size {
            return Err(bad_request());
        }
        // What her door has already is passed over.
        let over = if held.is_empty() {
            have.saturating_sub(from)
        } else {
            0
        };
        let over = usize::try_from(over).unwrap_or(usize::MAX);
        held.extend_from_slice(data.get(over..).unwrap_or_default());
        while held.len() >= door::PIECE || (*read == size && !held.is_empty()) {
            let piece: Vec<u8> = held.drain(..held.len().min(door::PIECE)).collect();
            let said = door::say_piece(&mut say, &piece).await;
            have += piece.len() as u64;
            match answer.next(door::SHORT).await? {
                Event::File { file, have: there } if file == id && there == have => said?,
                Event::Error {
                    code,
                    retry_after,
                    run,
                    left,
                } => {
                    return Err(Refusal::Door {
                        code,
                        retry_after,
                        run,
                        left,
                    })
                }
                _ => return Err(Refusal::Odd),
            }
        }
    }
    match answer.next(door::SHORT).await? {
        Event::End => Ok(id),
        Event::Error {
            code,
            retry_after,
            run,
            left,
        } => Err(Refusal::Door {
            code,
            retry_after,
            run,
            left,
        }),
        _ => Err(Refusal::Odd),
    }
}

/// Files he took out of the box: her door needn't keep them. Ids it doesn't know are no error there.
async fn drop_files(settings: &Settings, pass: Option<Pass>, body: Body) -> Reply {
    let Drop { files } = body_of(body).await?;
    if files.is_empty() || files.len() > FILES {
        return Err(bad_request());
    }
    let pass = need(pass)?;
    let _place = place(&settings.shorts).await?;
    let ask = Ask::new("drop", json!({"pass": pass.secret(), "files": files}));
    match only(door::once(settings, ask).await?)? {
        Event::Dropped => ok(json!({"dropped": true})),
        _ => Err(Refusal::Odd),
    }
}

/// A picture of this chat, by the id her door gave it. What it is, its own first bytes say; anything else is no picture.
async fn picture(settings: &Settings, pass: Option<Pass>, query: &str) -> Reply {
    let pass = need(pass)?;
    let mut asked = url::form_urlencoded::parse(query.as_bytes());
    let id = match (asked.next(), asked.next()) {
        (Some((name, id)), None) if name == "picture" => {
            Id::try_from(id.into_owned()).map_err(|_| bad_request())?
        }
        _ => return Err(bad_request()),
    };
    let _place = place_within(&settings.pictures, PICTURE_PLACE).await?;
    let ask = Ask::new("picture", json!({"pass": pass.secret(), "picture": id}));
    let mut bytes: Vec<u8> = Vec::new();
    for event in door::once(settings, ask).await? {
        match event {
            Event::Piece { at, data } if at == bytes.len() as u64 => {
                bytes.extend(door::bytes_of(&data).ok_or(Refusal::Odd)?);
                if bytes.len() > PICTURE {
                    return Err(Refusal::Odd);
                }
            }
            _ => return Err(Refusal::Odd),
        }
    }
    let kind = Picture::of(&bytes).ok_or(Refusal::Odd)?;
    let mut res = Response::new(Body::from(bytes));
    let h = res.headers_mut();
    reply::security_headers(h, true);
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind.word()));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // Opened by itself it is still only a picture: nothing in it may run or load.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(res)
}

async fn unlock(
    app: &Arc<App>,
    settings: &Settings,
    him: &Him,
    pass: Option<Pass>,
    body: Body,
) -> Reply {
    match body_of::<Unlock>(body).await? {
        Unlock::Begin {} => {
            let _place = place(&settings.shorts).await?;
            let ask = Ask::new("unlock", json!({"step": "begin"}));
            challenge(
                app,
                only(door::once(settings, ask).await?)?,
                Purpose::Unlock,
            )
            .await
        }
        Unlock::Answer {
            challenge_id,
            credential,
        } => {
            let _place = place(&settings.shorts).await?;
            let ask = Ask::new(
                "unlock",
                json!({"step": "answer", "challenge_id": challenge_id, "credential": credential.0}),
            );
            let Event::Unlocked { pass, until } = only(door::once(settings, ask).await?)? else {
                return Err(Refusal::Odd);
            };
            let age = until
                .seconds_from(identity::now_ms())
                .clamp(0, LONGEST_PASS_S);
            let mut res = reply::json(StatusCode::OK, &json!({"until": until}), true);
            put_cookie(&mut res, Some((him, &pass, age)));
            Ok(res)
        }
        Unlock::Lock {} => {
            if let Some(pass) = pass {
                lock(settings, &pass).await?;
            }
            let mut res = reply::json(StatusCode::OK, &json!({"locked": true}), true);
            put_cookie(&mut res, None);
            Ok(res)
        }
    }
}

async fn lock(settings: &Settings, pass: &Pass) -> Result<(), Refusal> {
    let _place = place(&settings.urgent).await?;
    let ask = Ask::new("unlock", json!({"step": "lock", "pass": pass.secret()}));
    match only(door::once(settings, ask).await?)? {
        Event::Locked => Ok(()),
        _ => Err(Refusal::Odd),
    }
}

/// Works without an unlock, so that it never fails because the twelve hours are over.
async fn stop(settings: &Settings, body: Body) -> Reply {
    let Stop { run } = body_of(body).await?;
    let _place = place(&settings.urgent).await?;
    match only(door::once(settings, Ask::new("stop", json!({"run": run}))).await?)? {
        Event::Stopping { .. } => ok(json!({"stopping": true})),
        _ => Err(Refusal::Odd),
    }
}

/// "Deny" in one step and without an unlock; "once" in two, with a touch of its own.
async fn approval(app: &Arc<App>, settings: &Settings, pass: Option<Pass>, body: Body) -> Reply {
    let Approval {
        step,
        run,
        request,
        generation,
        choice,
        challenge_id,
        credential,
    } = body_of(body).await?;
    let mut fields = json!({"step": match step { Step::Begin => "begin", Step::Answer => "answer" }, "run": run,
        "request": request, "generation": generation, "choice": choice});
    let Some(o) = fields.as_object_mut() else {
        return Err(Refusal::Odd);
    };
    let lane = match (step, choice, challenge_id, credential) {
        (Step::Answer, Choice::Deny, None, None) => &settings.urgent,
        (Step::Begin, Choice::Once, None, None) => {
            o.insert("pass".into(), json!(need(pass)?.secret()));
            &settings.shorts
        }
        (Step::Answer, Choice::Once, Some(challenge_id), Some(credential)) => {
            o.insert("pass".into(), json!(need(pass)?.secret()));
            o.insert("challenge_id".into(), json!(challenge_id));
            o.insert("credential".into(), credential.0);
            &settings.shorts
        }
        // A "deny" with a touch, a "once" without one, a "begin" for "deny".
        _ => return Err(bad_request()),
    };
    let _place = place(lane).await?;
    let event = only(door::once(settings, Ask::new("approval", fields)).await?)?;
    if step == Step::Begin {
        return challenge(app, event, Purpose::Once).await;
    }
    match event {
        Event::Answered {
            request: which,
            choice: chosen,
        } if which == request && chosen == choice => ok(json!({"choice": choice})),
        _ => Err(Refusal::Odd),
    }
}

/// His message, and her answer as an event stream like the ordinary chat's.
async fn send(
    settings: &Settings,
    pass: Option<Pass>,
    body: Body,
) -> Result<Response<Body>, Refusal> {
    let Send {
        message_id,
        text,
        files,
        meanwhile,
        run,
    } = body_of(body).await?;
    let twice = (1..files.len()).any(|i| {
        files
            .get(i)
            .is_some_and(|f| files.iter().take(i).any(|g| g == f))
    });
    let empty = text.trim().is_empty() && files.is_empty();
    if !is_uuid(&message_id) || empty || text.contains('\0') || twice || files.len() > FILES {
        return Err(bad_request());
    }
    if text.len() > TEXT {
        return Err(Refusal::code(Code::TooLarge));
    }
    let pass = need(pass)?;
    let mut fields = json!({"pass": pass.secret(), "message_id": message_id, "text": text});
    if let (false, Some(o)) = (files.is_empty(), fields.as_object_mut()) {
        o.insert("files".into(), json!(files));
    }
    let lane = match (meanwhile, run, fields.as_object_mut()) {
        (None, None, _) => &settings.talks,
        // A hint has places of its own: five answers under way must not be in its way.
        // It has no files: they would belong to a message.
        (Some(Meanwhile::Steer), Some(run), Some(o)) if files.is_empty() => {
            o.insert("while".into(), json!("steer"));
            o.insert("run".into(), json!(run));
            &settings.hints
        }
        // A hint without its answer, or an answer without a hint.
        _ => return Err(bad_request()),
    };
    let place = Arc::clone(lane)
        .try_acquire_owned()
        .map_err(|_| too_many())?;
    let ask = Ask::new("send", fields);
    let (page, events) = mpsc::channel::<Bytes>(PAGE_BEHIND);
    let settings = settings.clone();
    // Its own task from the first byte: hyper drops a request's future with its connection, and she must not notice.
    egress::spawn_in_context(async move {
        let _place = place;
        let since = Instant::now();
        note("send", follow(&settings, ask, page).await, since);
    });
    let body = Body::from_stream(futures_util::stream::unfold(events, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<_, std::convert::Infallible>(frame), rx))
    }));
    let mut res = Response::new(body);
    let h = res.headers_mut();
    reply::security_headers(h, true);
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}

/// Reads her answer to its end, whether or not a page still listens, and says how it went.
async fn follow(settings: &Settings, ask: Ask, page: mpsc::Sender<Bytes>) -> &'static str {
    let mut page = Some(page);
    let mut tell = |v: Value| {
        let frame = Bytes::from(format!("data: {v}\n\n"));
        // Gone, or so far behind that it has gone: she is not held up for it.
        if page.as_ref().is_some_and(|p| p.try_send(frame).is_err()) {
            page = None;
        }
    };
    let until = Instant::now() + LONGEST_TALK;
    let mut answer = match door::open(settings, ask).await {
        Ok(answer) => answer,
        Err(why) => {
            tell(why.for_page());
            return why.word();
        }
    };
    loop {
        let next = if Instant::now() < until {
            answer.next(settings.silence).await
        } else {
            Err(Refusal::Lost)
        };
        match next {
            Ok(event) => {
                if let Some(v) = event.for_page() {
                    tell(v);
                }
                match event {
                    Event::End => return "ok",
                    Event::Error { code, .. } => return code.word(),
                    _ => {}
                }
            }
            Err(why) => {
                tell(why.for_page());
                return why.word();
            }
        }
    }
}

/// Before a sign-out: his unlock, if this really is his session. A made-up cookie starts nothing.
pub async fn before_sign_out(app: &Arc<App>, creds: &Creds) -> Option<Pass> {
    app.config.novie_tab.as_ref()?;
    creds.cookie(COOKIE)?;
    let him = who(app, creds, SIGN_OUT).await?;
    pass_of(creds, &him)
}

/// After it: the browser forgets the unlock at once and the door is told, without making him wait for it.
pub fn after_sign_out(app: &Arc<App>, pass: Pass, res: &mut Response<Body>) {
    put_cookie(res, None);
    let Some(settings) = app.config.novie_tab.clone() else {
        return;
    };
    egress::spawn_in_context(async move {
        let since = Instant::now();
        let how = lock(&settings, &pass).await;
        note("lock", how.map_or_else(|why| why.word(), |()| "ok"), since);
    });
}

#[cfg(test)]
#[path = "novie_tab/tests.rs"]
mod tests;
