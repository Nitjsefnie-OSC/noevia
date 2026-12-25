//! `/api/cli-providers/*` (subscription sign-in slice 1; contract
//! `agents/plans/2026-12-04-cli-runner-contract.md`, behind `cliSignIn`): each account's own sign-in
//! to the official CLIs, relayed to the CLI runner (`bins/cli-runner`) over its Unix socket.
//!
//! - Order of checks (contract §1): the session gate (401; 403 for a bad Origin or CSRF token on
//!   POST and DELETE), then `cliSignIn` off is 404 for every method, then an unknown cli, path or
//!   login id is 404, then a method the path does not take is 405. A login id that is another
//!   account's is 404 from the runner, never 403.
//! - The account comes only from the session. Every runner request carries a capability
//!   for that one request (its account, operation, login and contents), good once and for 30 s, signed
//!   with the key the runner made at its start (`cap.key`, readable by this process only); the runner
//!   takes the account from that and nothing else.
//! - The list also says what each sign-in is good for (A57): `uses: {chat, code}`, each `{ok, reason}`, and `models`,
//!   the names the program takes (`null`: not known, never a guess). `chat.ok` is the rule that lists the account's row
//!   ([`no_chat`]), and a chat's picked model must be one of `models` ([`picked_model`]).
//! - Members and administrators alike reach only their own sign-in. There is no account parameter.
//! - The email is masked here (`server_chatgpt_status::mask_email`) before it leaves the server.
//! - Error bodies never carry tokens, home paths, CLI stderr or a sign-in URL.
//! - The sign-in terminal is SSE down (`GET …/login/{id}/events`) and gated POSTs up
//!   (`input`, `resize`, `cancel`); PTY bytes are relayed, never logged or kept here.
//! - Slice 3b, behind `cliTurns` as well: `POST …/claude/turn` runs one owner-started turn in the caller's own
//!   signed-in Claude Code (the runner's per-account sidecar) and answers SSE: `data: {"t":"turn","ev":{…}}` per event,
//!   then `data: {"t":"end"}`. `POST …/claude/turn/cancel` stops it; a browser that goes away mid-turn cancels it too.
//!   The body is exactly `{prompt, model?, effort?}`: any other field (a space, a project, a chat, Diary data) is 400,
//!   so nothing but what the person typed reaches the CLI. A person at a browser only (session + Origin + CSRF; a
//!   device token is refused); no schedule, background job or `/v1` caller can start one. The prompt is never logged.

use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use cli_runner_proto::{
    models::{documented, Model},
    Answer, Capability, Cli, Event, ExitReason, Facts, Op, Refusal, Request as RunnerRequest,
    RevokeFailure, TurnLine, TurnRequest, MAX_INPUT_BYTES, MAX_TURN_PROMPT,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub const PREFIX: &str = "/api/cli-providers";
/// The runner's answer limit (contract §9: 504 `runner_timeout`).
const RUNNER_TIMEOUT: Duration = Duration::from_secs(10);
/// Logout answer limit: above cli-runner's 20 s logout timeout so a timed-out provider revoke still
/// deletes the local home and returns `revokeConfirmed: false` rather than 504 (#4110).
const LOGOUT_RUNNER_TIMEOUT: Duration = Duration::from_secs(25);
/// Account wipe answer limit: covers up to three signed-in CLIs each timing out at 20 s (#4110).
const WIPE_RUNNER_TIMEOUT: Duration = Duration::from_secs(70);
/// SSE keep-alive (contract §5.1).
const PING: Duration = Duration::from_secs(20);
/// A capability's life: long enough for one request.
const CAP_MS: i64 = 30_000;
/// The most an input or resize body may be before it is refused unread.
const BODY_LIMIT: usize = 16 * 1024;
/// The most a turn body may be: a prompt of [`MAX_TURN_PROMPT`] bytes with every byte JSON-escaped (`\u00XX`), plus
/// the other fields. The prompt's own limit is checked after parsing, on the prompt itself (T2 #3975).
pub(crate) const TURN_BODY_LIMIT: usize = 6 * MAX_TURN_PROMPT + 4 * 1024;
/// A turn's keep-alive: short, because a write is how a browser that went away is noticed (and its turn cancelled).
const TURN_PING: Duration = Duration::from_secs(1);
/// A frame the reader has not taken within this long means it is gone: a connected reader that stopped reading
/// would otherwise hold the turn, its runner connection and an admission permit (T2 #3975 L1).
const TURN_SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// No turn runs longer: it is cancelled and its stream ends with `{"t":"end","error":"too_long"}` (T2 #3975 L1).
const TURN_MAX: Duration = Duration::from_secs(30 * 60);
const TURN_LIMITS: TurnLimits = TurnLimits {
    ping: TURN_PING,
    send: TURN_SEND_TIMEOUT,
    max: TURN_MAX,
};
/// How long a turn may take to start: the runner may first start the account's sidecar (up to 15 s), then the CLI.
const TURN_START_TIMEOUT: Duration = Duration::from_secs(60);

/// A turn's body: exactly these fields (`deny_unknown_fields`), so no space, project, chat or Diary data rides along.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnBody {
    prompt: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

/// Where the runner listens and its key file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunnerPaths {
    pub socket: PathBuf,
    pub key_file: PathBuf,
}

impl RunnerPaths {
    pub fn from_env(socket: Option<String>, key: Option<String>) -> Option<RunnerPaths> {
        let socket = PathBuf::from(socket.filter(|s| !s.trim().is_empty())?);
        let key_file = key
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| socket.with_file_name("cap.key"));
        Some(RunnerPaths { socket, key_file })
    }
}

/// Whether this module answers `path` (every method).
pub fn owns(path: &str) -> bool {
    path == PREFIX
        || path
            .strip_prefix(PREFIX)
            .is_some_and(|r| r.starts_with('/'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    List,
    Refresh(Cli),
    Login(Cli),
    Logout(Cli),
    /// `DELETE …/login/{id}`.
    LoginOne(Cli, String),
    Events(Cli, String),
    Input(Cli, String),
    Resize(Cli, String),
    Cancel(Cli, String),
    /// `POST …/claude/turn` (slice 3b).
    Turn(Cli),
    /// `POST …/claude/turn/cancel`.
    TurnCancel(Cli),
    /// `PUT …/{cli}/enabled` (S4a): the account's own switch for one sign-in.
    Enabled(Cli),
}

impl Target {
    fn parse(path: &str) -> Option<Target> {
        if path == PREFIX {
            return Some(Target::List);
        }
        let rest = path.strip_prefix(PREFIX)?.strip_prefix('/')?;
        let segs: Vec<&str> = rest.split('/').collect();
        let cli = Cli::parse(segs.first()?)?;
        let login = |i: usize| -> Option<String> {
            segs.get(i)
                .filter(|id| cli_runner_proto::is_login_id(id))
                .map(|id| (*id).to_owned())
        };
        Some(match segs.as_slice() {
            [_, "refresh"] => Target::Refresh(cli),
            [_, "login"] => Target::Login(cli),
            [_, "logout"] => Target::Logout(cli),
            [_, "login", _] => Target::LoginOne(cli, login(2)?),
            [_, "login", _, "events"] => Target::Events(cli, login(2)?),
            [_, "login", _, "input"] => Target::Input(cli, login(2)?),
            [_, "login", _, "resize"] => Target::Resize(cli, login(2)?),
            [_, "login", _, "cancel"] => Target::Cancel(cli, login(2)?),
            // Turns for the CLIs that have them (Claude, Codex, agy).
            [_, "turn"] if has_turns(cli) => Target::Turn(cli),
            [_, "turn", "cancel"] if has_turns(cli) => Target::TurnCancel(cli),
            [_, "enabled"] if has_turns(cli) => Target::Enabled(cli),
            _ => return None,
        })
    }

    /// The methods the path takes (the `Allow` of its 405).
    fn allow(&self) -> &'static str {
        match self {
            Target::List | Target::Events(..) => "GET",
            Target::LoginOne(..) => "DELETE",
            Target::Enabled(..) => "PUT",
            _ => "POST",
        }
    }

    fn takes(&self, m: &Method) -> bool {
        match self {
            Target::List => m == Method::GET || m == Method::HEAD,
            Target::Events(..) => m == Method::GET,
            Target::LoginOne(..) => m == Method::DELETE,
            Target::Enabled(..) => m == Method::PUT,
            _ => m == Method::POST,
        }
    }
}

fn not_found() -> Response<Body> {
    reply::json(StatusCode::NOT_FOUND, &json!({"error": "not found"}), true)
}

fn coded(status: StatusCode, error: &str, code: &str) -> Response<Body> {
    reply::json(status, &json!({"error": error, "code": code}), true)
}

fn refused(r: Refusal) -> Response<Body> {
    match r {
        Refusal::NotFound => not_found(),
        Refusal::Forbidden => coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "Sign-in to this program is unavailable right now.",
            "runner_unavailable",
        ),
        Refusal::BadRequest => coded(
            StatusCode::BAD_REQUEST,
            "The request is not valid.",
            "bad_request",
        ),
        Refusal::LoginInProgress => coded(
            StatusCode::CONFLICT,
            "A sign-in is already running.",
            "login_in_progress",
        ),
        Refusal::NotInstalled => coded(
            StatusCode::CONFLICT,
            "This program is not installed on the server.",
            "not_installed",
        ),
        Refusal::TerminalOnly => coded(
            StatusCode::CONFLICT,
            "This program signs in from its own terminal.",
            "terminal_only",
        ),
        Refusal::LoginEnded => coded(
            StatusCode::CONFLICT,
            "This sign-in has ended.",
            "login_ended",
        ),
        Refusal::TooLarge => too_large(),
        Refusal::Busy => {
            let mut res = coded(
                StatusCode::TOO_MANY_REQUESTS,
                "Busy, try again in a moment.",
                "busy",
            );
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            res
        }
        Refusal::Internal => coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong with the sign-in.",
            "internal",
        ),
        Refusal::Unavailable => coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "This program cannot reach its provider from this server right now.",
            "provider_unreachable",
        ),
        Refusal::Starting => {
            let mut res = coded(
                StatusCode::SERVICE_UNAVAILABLE,
                "The sign-in service is still starting. Try again in a moment.",
                "starting",
            );
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            res
        }
    }
}

fn too_large() -> Response<Body> {
    coded(
        StatusCode::PAYLOAD_TOO_LARGE,
        "That is too much text at once.",
        "too_large",
    )
}

fn unavailable() -> Response<Body> {
    coded(
        StatusCode::SERVICE_UNAVAILABLE,
        "Sign-in to this program is unavailable right now.",
        "runner_unavailable",
    )
}

/// The account's switches for its sign-ins (S4a). No data directory means no per-account store to hold a
/// switch (and the switch route answers 503), so nothing is off; a switch file that cannot be read turns every
/// sign-in off (fail closed: a damaged file never turns a switched-off sign-in back on).
fn switches(app: &App, user: &str) -> server_projects::cli_provider_prefs::Prefs {
    use server_projects::cli_provider_prefs::{read_user, Prefs};
    let Some(root) = app.config.data_dir.as_ref() else {
        return Prefs::Off(Vec::new());
    };
    match server_projects::store::user_dir(root, user) {
        Ok(dir) => read_user(&dir),
        Err(_) => Prefs::Unreadable,
    }
}

/// The provider object with the account's switch: `enabled` is `true` unless the account switched this sign-in
/// off. A program that runs no turns (Freebuff) has no switch and is always `true`.
fn with_enabled(mut v: Value, off: &server_projects::cli_provider_prefs::Prefs) -> Value {
    let cli = v.get("cli").and_then(Value::as_str);
    let switchable =
        cli.is_some_and(|c| server_projects::cli_provider_prefs::SWITCHABLE.contains(&c));
    let enabled = !switchable || !cli.is_some_and(|c| off.is_off(c));
    if let Some(o) = v.as_object_mut() {
        o.insert("enabled".to_owned(), Value::Bool(enabled));
    }
    v
}

/// Why no chat of the account may use `cli`, whatever its sign-in says (`None`: nothing here stops it).
fn chat_off(
    app: &App,
    off: &server_projects::cli_provider_prefs::Prefs,
    cli: Cli,
) -> Option<&'static str> {
    if !app.config.cli_turns {
        Some("turns_off")
    } else if off.is_off(cli.as_str()) {
        Some("switched_off")
    } else {
        None
    }
}

/// The one rule for whether the account's chats can use a sign-in: `Ok` lists its row and lets it be picked. `Err` is
/// why not; `Err(None)` when the account is not signed in to it, which `state` already says.
fn no_chat(
    app: &App,
    off: &server_projects::cli_provider_prefs::Prefs,
    f: &Facts,
) -> Result<(), Option<&'static str>> {
    if !f.installed {
        return Err(Some("not_installed"));
    }
    if !has_turns(f.cli) || f.state != "signed_in" {
        return Err(None);
    }
    if let Some(why) = chat_off(app, off, f.cli) {
        return Err(Some(why));
    }
    // A runner image older than codex's and agy's turns cannot run them; claude's turns are as old as the runner.
    if f.cli != Cli::Claude && !f.turns {
        return Err(Some("runner_old"));
    }
    Ok(())
}

/// The same for Code: the harness that signs in with this CLI's login (`GET /api/code/harnesses` has it `available`
/// and `signedIn`).
fn no_code(
    app: &App,
    off: &server_projects::cli_provider_prefs::Prefs,
    f: &Facts,
) -> Result<(), Option<&'static str>> {
    if let Some(why) = crate::code_harness_routes::unavailable_with(app, f.cli) {
        return Err(Some(why));
    }
    if f.state != "signed_in" {
        return Err(None);
    }
    if off.is_off(f.cli.as_str()) {
        return Err(Some("switched_off"));
    }
    Ok(())
}

/// The models the account's sign-in takes by name: only what the program itself gives or documents for exactly the
/// version that runs, and only where a picked one reaches it: chats can use the sign-in ([`no_chat`]) and a chat's own
/// model is read (`perChatModel`). `None` otherwise, so no name is offered that would change nothing.
fn models_of(
    app: &App,
    off: &server_projects::cli_provider_prefs::Prefs,
    f: &Facts,
) -> Option<Vec<Model>> {
    if !app.config.per_chat_model || no_chat(app, off, f).is_err() {
        return None;
    }
    let own = f.models.clone().map(|mut l| {
        l.retain(Model::is_valid);
        l
    });
    own.filter(|l| !l.is_empty())
        .or_else(|| documented(f.cli, f.version.as_deref()))
}

/// One entry of the account's list: the provider object, its switch, what it is good for and its models.
fn account_row(app: &App, off: &server_projects::cli_provider_prefs::Prefs, f: &Facts) -> Value {
    let mut v = with_enabled(provider(f), off);
    let said = |r: Result<(), Option<&'static str>>| match r {
        Ok(()) => json!({"ok": true, "reason": null}),
        Err(why) => json!({"ok": false, "reason": why}),
    };
    if let Some(o) = v.as_object_mut() {
        o.insert(
            "uses".to_owned(),
            json!({"chat": said(no_chat(app, off, f)), "code": said(no_code(app, off, f))}),
        );
        o.insert("models".to_owned(), json!(models_of(app, off, f)));
    }
    v
}

/// A turn on a sign-in the account switched off is refused before it reaches the runner.
fn switched_off() -> Response<Body> {
    coded(
        StatusCode::CONFLICT,
        "This sign-in is turned off in Settings.",
        "provider_disabled",
    )
}

/// `PUT /api/cli-providers/{cli}/enabled` with exactly `{"enabled": true|false}`: the account's switch. It only
/// records the choice. The sign-in itself (the CLI's credentials in the runner) is never read, signed out or
/// deleted by it, so turning a sign-in back on needs no new sign-in. It needs no runner, so a person can switch a
/// sign-in off while the runner is down.
async fn set_enabled(app: &Arc<App>, user: &str, cli: Cli, body: Body) -> Response<Body> {
    use server_projects::store::StoreError;
    let doc = match json_body(body).await {
        Ok(v) => v,
        Err(res) => return *res,
    };
    let Some(enabled) = doc
        .as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.get("enabled"))
        .and_then(Value::as_bool)
    else {
        return refused(Refusal::BadRequest);
    };
    let Some(root) = app.config.data_dir.clone() else {
        return unavailable();
    };
    let (user, name) = (user.to_owned(), cli.as_str());
    let done = tokio::task::spawn_blocking(move || {
        let dir = server_projects::store::user_dir(&root, &user)?;
        server_projects::cli_provider_prefs::set_enabled(
            &dir,
            server_store::RustProjects::owned(),
            name,
            enabled,
        )
    })
    .await;
    match done {
        Ok(Ok(_)) => reply::json(
            StatusCode::OK,
            &json!({"cli": name, "enabled": enabled}),
            true,
        ),
        Ok(Err(StoreError::Busy)) => coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "Settings are busy. Try again in a moment.",
            "busy",
        ),
        Ok(Err(StoreError::Gone)) => coded(StatusCode::GONE, "This account is gone.", "gone"),
        Ok(Err(StoreError::Corrupt | StoreError::Unsupported)) => coded(
            StatusCode::CONFLICT,
            "This account's sign-in switches cannot be read, so every sign-in stays off. Turn one off to reset them all to off, then turn on the ones you want.",
            "switches_unreadable",
        ),
        _ => coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong saving the switch.",
            "internal",
        ),
    }
}

fn timed_out() -> Response<Body> {
    coded(
        StatusCode::GATEWAY_TIMEOUT,
        "Busy, try again in a moment.",
        "runner_timeout",
    )
}

/// The §2 provider object, from what the runner reports. The email is masked here.
pub fn provider(f: &Facts) -> Value {
    let (title, via) = match f.cli {
        Cli::Claude => ("Claude (your subscription)", "Claude Code"),
        Cli::Agy => ("Gemini (your Google account)", "Google Antigravity"),
        Cli::Freebuff => ("Freebuff", "terminal only"),
        Cli::Codex => ("ChatGPT (your subscription)", "OpenAI Codex"),
    };
    let email = f.email.as_deref().and_then(mask);
    json!({
        "cli": f.cli.as_str(),
        "title": title,
        "via": via,
        "installed": f.installed,
        "version": f.version,
        "state": f.state,
        "plan": if f.cli == Cli::Agy { None } else { f.plan.clone() },
        "email": email,
        "checkedAt": f.checked_at,
        "canSignIn": f.installed && f.cli != Cli::Freebuff,
        "loginId": f.login_id,
    })
}

/// Static plain-English revoke warning for `POST /api/cli-providers/{cli}/logout` when the runner
/// could not confirm remote revocation (#4110). Never includes CLI stdout/stderr or token text.
pub fn revoke_warning_text(cli: Cli) -> &'static str {
    match cli {
        Cli::Claude => "Signed out on this device; the provider did not confirm the revoke. Claude may still have access until you revoke it in your Claude account settings (claude.ai).",
        Cli::Codex => "Signed out on this device; the provider did not confirm the revoke. OpenAI may still have access until you revoke it in your OpenAI account settings (chatgpt.com).",
        Cli::Agy => "Signed out on this device; the provider did not confirm the revoke. Google may still have access until you revoke it in your Google Account security settings (myaccount.google.com).",
        Cli::Freebuff => "Signed out on this device; the provider did not confirm the revoke. The provider may still have access until you revoke this app in your provider account settings.",
    }
}

/// Attaches `#4110` revoke confirmation metadata to a logout response. Fails closed (`false`) if an
/// older runner answer omitted `revoke_confirmed`.
pub fn apply_logout_revoke(v: &mut Value, cli: Cli, answer: &Answer) {
    let confirmed = answer.revoke_confirmed.unwrap_or(false);
    if let Some(o) = v.as_object_mut() {
        o.insert("revokeConfirmed".into(), Value::Bool(confirmed));
        if !confirmed {
            let reason = answer.revoke_failure.unwrap_or(RevokeFailure::Failed);
            let reason_str = match reason {
                RevokeFailure::Failed => "failed",
                RevokeFailure::TimedOut => "timed_out",
                RevokeFailure::Unavailable => "unavailable",
            };
            o.insert("revokeFailure".into(), Value::String(reason_str.into()));
            o.insert(
                "revokeWarning".into(),
                Value::String(revoke_warning_text(cli).into()),
            );
        }
    }
}

#[cfg(feature = "rust-chatgpt-status")]
fn mask(email: &str) -> Option<String> {
    server_chatgpt_status::mask_email(&js_json::JValue::from(email))
}

/// Without the ChatGPT status crate (a no-default-features build): the same rule, on chars.
#[cfg(not(feature = "rust-chatgpt-status"))]
fn mask(email: &str) -> Option<String> {
    let at = email.rfind('@')?;
    let first: String = email.get(..at)?.chars().take(1).collect();
    Some(
        format!("{first}\u{2026}{}", email.get(at..)?)
            .chars()
            .take(120)
            .collect(),
    )
}

fn events_path(cli: Cli, id: &str) -> String {
    format!("{PREFIX}/{}/login/{id}/events", cli.as_str())
}

/// One runner connection with its request already sent and its answer read.
struct Conn {
    answer: Answer,
    rest: BufReader<tokio::net::unix::OwnedReadHalf>,
}

enum CallError {
    Unavailable,
    Timeout,
}

async fn call(
    paths: &RunnerPaths,
    user: &str,
    op: Op,
    cli: Option<Cli>,
    req: RunnerRequest,
) -> Result<Conn, CallError> {
    call_within(RUNNER_TIMEOUT, paths, user, op, cli, req).await
}

async fn call_within(
    limit: Duration,
    paths: &RunnerPaths,
    user: &str,
    op: Op,
    cli: Option<Cli>,
    req: RunnerRequest,
) -> Result<Conn, CallError> {
    // A runner that restarted made a new key: one more try with the key read again.
    for attempt in 0..2 {
        let conn = tokio::time::timeout(limit, call_once(paths, user, op, cli, req.clone()))
            .await
            .map_err(|_| CallError::Timeout)??;
        if conn.answer.refusal == Some(Refusal::Forbidden) && attempt == 0 {
            continue;
        }
        return Ok(conn);
    }
    Err(CallError::Unavailable)
}

async fn call_once(
    paths: &RunnerPaths,
    user: &str,
    op: Op,
    cli: Option<Cli>,
    mut req: RunnerRequest,
) -> Result<Conn, CallError> {
    let key = tokio::fs::read(&paths.key_file)
        .await
        .map_err(|_| CallError::Unavailable)?;
    req.op = Some(op);
    req.cli = cli;
    let mut nonce = [0u8; 16];
    rand_core::RngCore::try_fill_bytes(&mut rand_core::OsRng, &mut nonce)
        .map_err(|_| CallError::Unavailable)?;
    req.cap = Capability::for_request(user, &req, nonce, identity::now_ms() + CAP_MS)
        .and_then(|cap| cli_runner_proto::sign(&key, &cap))
        .ok_or(CallError::Unavailable)?;
    let stream = tokio::net::UnixStream::connect(&paths.socket)
        .await
        .map_err(|_| CallError::Unavailable)?;
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_vec(&req).map_err(|_| CallError::Unavailable)?;
    line.push(b'\n');
    write
        .write_all(&line)
        .await
        .map_err(|_| CallError::Unavailable)?;
    write.flush().await.map_err(|_| CallError::Unavailable)?;
    // The write half stays open for the stream's life (closing it is fine too: the runner reads one line).
    drop(write);
    let mut rest = BufReader::new(read);
    let mut first = String::new();
    match rest.read_line(&mut first).await {
        Ok(n) if n > 0 => {}
        _ => return Err(CallError::Unavailable),
    }
    let answer: Answer =
        serde_json::from_str(first.trim_end()).map_err(|_| CallError::Unavailable)?;
    Ok(Conn { answer, rest })
}

fn call_failed(e: CallError) -> Response<Body> {
    match e {
        CallError::Unavailable => unavailable(),
        CallError::Timeout => timed_out(),
    }
}

/// A JSON body of at most [`BODY_LIMIT`] bytes (`Err`: its response).
async fn json_body(body: Body) -> Result<Value, Box<Response<Body>>> {
    json_body_within(body, BODY_LIMIT).await
}

async fn json_body_within(body: Body, limit: usize) -> Result<Value, Box<Response<Body>>> {
    let bytes = match http_body_util::Limited::new(body, limit).collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) if e.is::<http_body_util::LengthLimitError>() => return Err(Box::new(too_large())),
        Err(_) => return Err(Box::new(refused(Refusal::BadRequest))),
    };
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| Box::new(refused(Refusal::BadRequest)))
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let method = req.method().clone();
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    // After the gate, so a signed-out caller cannot probe the flag (401 either way).
    if !app.config.cli_sign_in {
        return not_found();
    }
    let Some(target) = Target::parse(&path) else {
        return not_found();
    };
    if matches!(target, Target::Turn(_) | Target::TurnCancel(_)) && !app.config.cli_turns {
        return not_found();
    }
    if !target.takes(&method) {
        let mut res = reply::json(
            StatusCode::METHOD_NOT_ALLOWED,
            &json!({"error": "Method not allowed"}),
            true,
        );
        res.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static(target.allow()));
        return res;
    }
    if matches!(
        target,
        Target::Turn(_) | Target::Login(_) | Target::Input(..) | Target::Refresh(_)
    ) {
        if let Some(refused) = crate::egress::refuse_if_tenant_tainted(app, &id.user.id).await {
            return refused;
        }
    }
    // A subscription sign-in needs a person at a browser: a session, never a device token or the legacy shared
    // token (which skips CSRF; T2 #4006 M1).
    if !crate::provider_routes::is_browser(&id.credential) {
        return identity::Rejection::Refused(server_auth::Refusal::BrowserOnly).into_response();
    }
    let user = id.user.id.clone();
    if let Target::Enabled(cli) = &target {
        return set_enabled(app, &user, *cli, body).await;
    }
    let Some(paths) = app.config.cli_runner.clone() else {
        return unavailable();
    };
    let ok_json = |status: StatusCode, v: Value| reply::json(status, &v, true);
    let no_content = || {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NO_CONTENT;
        reply::security_headers(res.headers_mut(), true);
        res
    };
    match target {
        Target::List => {
            let (mine, installed) = tokio::join!(
                call(&paths, &user, Op::Status, None, RunnerRequest::default()),
                installed_facts(&paths, None),
            );
            match mine {
                Ok(c) if c.answer.ok => {
                    let off = switches(app, &user);
                    let list: Vec<Value> = c
                        .answer
                        .providers
                        .unwrap_or_default()
                        .into_iter()
                        .map(|f| account_row(app, &off, &as_installed(f, &installed)))
                        .collect();
                    ok_json(StatusCode::OK, json!({ "providers": list }))
                }
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
        Target::Refresh(cli) | Target::Logout(cli) => {
            if let Err(res) = json_body(body).await {
                return *res;
            }
            let is_logout = matches!(target, Target::Logout(_));
            let (op, limit) = if is_logout {
                (Op::Logout, LOGOUT_RUNNER_TIMEOUT)
            } else {
                (Op::Refresh, RUNNER_TIMEOUT)
            };
            match call_within(
                limit,
                &paths,
                &user,
                op,
                Some(cli),
                RunnerRequest::default(),
            )
            .await
            {
                Ok(c) if c.answer.ok => {
                    match c.answer.providers.as_deref().and_then(<[Facts]>::first) {
                        Some(f) => {
                            let mut v = account_row(app, &switches(app, &user), f);
                            if is_logout {
                                apply_logout_revoke(&mut v, cli, &c.answer);
                            }
                            ok_json(StatusCode::OK, v)
                        }
                        None => refused(Refusal::Internal),
                    }
                }
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
        Target::Login(cli) => {
            if let Err(res) = json_body(body).await {
                return *res;
            }
            match call(
                &paths,
                &user,
                Op::Login,
                Some(cli),
                RunnerRequest::default(),
            )
            .await
            {
                Ok(c) if c.answer.ok => {
                    let Some(login) = c.answer.login_id else {
                        return refused(Refusal::Internal);
                    };
                    ok_json(
                        StatusCode::CREATED,
                        json!({
                            "loginId": login,
                            "expiresAt": c.answer.expires_at,
                            "events": events_path(cli, &login),
                        }),
                    )
                }
                Ok(c) if c.answer.refusal == Some(Refusal::LoginInProgress) => {
                    let login = c.answer.login_id.unwrap_or_default();
                    ok_json(
                        StatusCode::CONFLICT,
                        json!({
                            "error": "A sign-in is already running.",
                            "code": "login_in_progress",
                            "loginId": login,
                            "events": events_path(cli, &login),
                        }),
                    )
                }
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
        Target::Input(cli, login) => {
            let doc = match json_body(body).await {
                Ok(v) => v,
                Err(res) => return *res,
            };
            let Some(d) = doc.get("d").and_then(Value::as_str) else {
                return refused(Refusal::BadRequest);
            };
            if d.len() > MAX_INPUT_BYTES {
                return too_large();
            }
            let req = RunnerRequest {
                login_id: Some(login),
                d: Some(d.to_owned()),
                ..RunnerRequest::default()
            };
            match call(&paths, &user, Op::Input, Some(cli), req).await {
                Ok(c) if c.answer.ok => no_content(),
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
        Target::Resize(cli, login) => {
            let doc = match json_body(body).await {
                Ok(v) => v,
                Err(res) => return *res,
            };
            let dim = |k: &str, lo: u64, hi: u64| {
                doc.get(k)
                    .and_then(Value::as_u64)
                    .filter(|v| (lo..=hi).contains(v))
                    .and_then(|v| u16::try_from(v).ok())
            };
            let (Some(cols), Some(rows)) = (dim("cols", 20, 400), dim("rows", 5, 200)) else {
                return refused(Refusal::BadRequest);
            };
            let req = RunnerRequest {
                login_id: Some(login),
                cols: Some(cols),
                rows: Some(rows),
                ..RunnerRequest::default()
            };
            match call(&paths, &user, Op::Resize, Some(cli), req).await {
                Ok(c) if c.answer.ok => no_content(),
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
        Target::Cancel(cli, login) | Target::LoginOne(cli, login) => {
            let req = RunnerRequest {
                login_id: Some(login),
                ..RunnerRequest::default()
            };
            match call(&paths, &user, Op::Cancel, Some(cli), req).await {
                Ok(c) if c.answer.ok => no_content(),
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
        Target::Events(cli, login) => {
            if let Err(rejection) = same_site(app, identity::creds_of(&parts)).await {
                return rejection.into_response();
            }
            events(&paths, &user, cli, login, &parts.headers, parts.uri.query()).await
        }
        Target::Turn(cli) => {
            // R3-1: Refuse frontier cloud CLI turns while this tenant is Diary-tainted.
            if crate::hermes_diary_bridge::diary_egress_tainted_for_ctx(app, &user).await {
                return crate::hermes_diary_bridge::diary_tainted_refused_response();
            }
            let v = match json_body_within(body, TURN_BODY_LIMIT).await {
                Ok(v) => v,
                Err(res) => return *res,
            };
            let Ok(t) = serde_json::from_value::<TurnBody>(v) else {
                return refused(Refusal::BadRequest);
            };
            let capped_effort = if id.user.role == server_auth::Role::Admin {
                t.effort
            } else {
                let max_effort = crate::reasoning_settings_routes::read_member_max_effort(app);
                cap_cli_effort(id.user.role, t.effort, &max_effort)
            };
            let mut turn = TurnRequest {
                prompt: t.prompt,
                model: t.model,
                effort: capped_effort,
            };
            if !turn.is_valid() {
                return refused(Refusal::BadRequest);
            }
            if switches(app, &user).is_off(cli.as_str()) {
                return switched_off();
            }
            turn.model = match picked_model(app, &user, cli, turn.model.take()).await {
                Ok(m) => m,
                Err(res) => return *res,
            };
            turn_stream(&paths, &user, cli, turn).await
        }
        // Answered above, before the runner is needed.
        Target::Enabled(_) => not_found(),
        Target::TurnCancel(cli) => {
            match call(
                &paths,
                &user,
                Op::TurnCancel,
                Some(cli),
                RunnerRequest::default(),
            )
            .await
            {
                Ok(c) if c.answer.ok => no_content(),
                Ok(c) => refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
                Err(e) => call_failed(e),
            }
        }
    }
}

/// One owner-started turn, relayed as SSE (see the module notes). A browser that goes away before the end cancels the
/// turn in the runner, so a closed tab never leaves the CLI working.
async fn turn_stream(
    paths: &RunnerPaths,
    user: &str,
    cli: Cli,
    turn: TurnRequest,
) -> Response<Body> {
    let req = RunnerRequest {
        turn: Some(turn),
        ..RunnerRequest::default()
    };
    let conn = match call_within(TURN_START_TIMEOUT, paths, user, Op::Turn, Some(cli), req).await {
        Ok(c) if c.answer.ok => c,
        Ok(c) => return refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
        Err(e) => return call_failed(e),
    };
    let turn_id = conn.answer.turn_id;
    let (tx, rx) = tokio::sync::mpsc::channel::<bytes::Bytes>(32);
    let (paths, user) = (paths.clone(), user.to_owned());
    crate::egress::spawn_in_context(async move {
        let mut lines = conn.rest.lines();
        let how = relay(&mut lines, &tx, TURN_LIMITS).await;
        drop(lines);
        drop(tx);
        if how != Relayed::Ended {
            // Only this turn: a cancel that arrives after it ended never stops the account's next one (L2).
            let _ = call(
                &paths,
                &user,
                Op::TurnCancel,
                Some(cli),
                RunnerRequest {
                    turn_id,
                    ..RunnerRequest::default()
                },
            )
            .await;
        }
    });
    sse_response(rx)
}

#[derive(Clone, Copy)]
struct TurnLimits {
    ping: Duration,
    send: Duration,
    max: Duration,
}

/// How a relayed turn finished. Anything but `Ended` cancels the turn in the runner.
#[derive(Debug, PartialEq, Eq)]
enum Relayed {
    /// The runner's `End` reached the reader.
    Ended,
    /// The reader went away, or stopped reading for `send` (L1).
    Gone,
    /// It ran for `max`: the stream ends with `{"t":"end","error":"too_long"}` (L1).
    TooLong,
    /// The runner's lines stopped with no `End` (it restarted, or a line did not parse): the stream ends with
    /// `{"t":"end","error":"interrupted"}`, never silently (L3).
    Interrupted,
}

fn sse_frame(data: &Value) -> bytes::Bytes {
    bytes::Bytes::from(format!("data: {data}\n\n"))
}

/// Relays the runner's turn lines to `tx` as SSE frames, with a keep-alive, until the turn ends one way or another.
/// Every write is bounded by `limits.send`, and the whole turn by `limits.max`.
async fn relay<R: tokio::io::AsyncBufRead + Unpin>(
    lines: &mut tokio::io::Lines<R>,
    tx: &tokio::sync::mpsc::Sender<bytes::Bytes>,
    limits: TurnLimits,
) -> Relayed {
    let put = |b: bytes::Bytes| async move { tx.send_timeout(b, limits.send).await.is_ok() };
    let deadline = tokio::time::sleep(limits.max);
    tokio::pin!(deadline);
    let mut ping = tokio::time::interval(limits.ping);
    ping.tick().await;
    let why = loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break Relayed::Interrupted };
                let Ok(l) = serde_json::from_str::<TurnLine>(&line) else { break Relayed::Interrupted };
                let (data, end) = match l {
                    TurnLine::Turn { ev } => (json!({"t": "turn", "ev": ev}), false),
                    TurnLine::End => (json!({"t": "end"}), true),
                };
                if !put(sse_frame(&data)).await {
                    return Relayed::Gone;
                }
                if end {
                    return Relayed::Ended;
                }
            }
            _ = ping.tick() => {
                if !put(bytes::Bytes::from_static(b": ping\n\n")).await {
                    return Relayed::Gone;
                }
            }
            () = tx.closed() => return Relayed::Gone,
            () = &mut deadline => break Relayed::TooLong,
        }
    };
    let error = if why == Relayed::TooLong {
        "too_long"
    } else {
        "interrupted"
    };
    if put(sse_frame(&json!({"t": "end", "error": error}))).await {
        why
    } else {
        Relayed::Gone
    }
}

/// An SSE response fed by `rx`.
fn sse_response(rx: tokio::sync::mpsc::Receiver<bytes::Bytes>) -> Response<Body> {
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx))
    });
    let mut res = Response::new(Body::from_stream(stream));
    let h = res.headers_mut();
    reply::security_headers(h, true);
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    res
}

/// `Last-Event-ID`, else `?after=`.
fn resume_after(headers: &HeaderMap, query: Option<&str>) -> Option<u64> {
    headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .or_else(|| {
            query?
                .split('&')
                .find_map(|kv| kv.strip_prefix("after="))
                .and_then(|v| v.parse().ok())
        })
}

/// The SSE frame of one runner event, or `None` (not shown: an `End`, or a URL that fails the
/// allowlist here too).
fn frame(e: &Event) -> Option<String> {
    let (id, data) = match e {
        Event::Out { id, d, replay } => {
            let v = if *replay {
                json!({"t": "out", "d": d, "replay": true})
            } else {
                json!({"t": "out", "d": d})
            };
            (*id, v)
        }
        Event::Url { id, href, .. } => {
            let host = cli_runner_proto::allowed_host(href)?;
            (*id, json!({"t": "url", "href": href, "host": host}))
        }
        Event::Exit { id, code, reason } => {
            let reason = match reason {
                ExitReason::Done => "done",
                ExitReason::Cancelled => "cancelled",
                ExitReason::Timeout => "timeout",
                ExitReason::Error => "error",
            };
            (*id, json!({"t": "exit", "code": code, "reason": reason}))
        }
        Event::Status { id, facts } => (*id, json!({"t": "status", "provider": provider(facts)})),
        Event::End => return None,
    };
    Some(format!("id: {id}\ndata: {data}\n\n"))
}

/// The sign-in terminal is read with a GET, which the session gate lets through from anywhere. It shows a running
/// sign-in, so it is held to where a write may come from: an `Origin` must be one of this server's, and without one a
/// `Sec-Fetch-Site` must say `same-origin` (a client that sends neither is no browser and passes).
async fn same_site(
    app: &Arc<App>,
    creds: server_auth::request::Creds,
) -> Result<(), identity::Rejection> {
    let layer = Arc::clone(&app.identity);
    let ok = tokio::task::spawn_blocking(move || layer.from_here_blocking(&creds))
        .await
        .map_err(|_| identity::Rejection::Unavailable)??;
    if ok {
        Ok(())
    } else {
        Err(identity::Rejection::Refused(server_auth::Refusal::Csrf))
    }
}

async fn events(
    paths: &RunnerPaths,
    user: &str,
    cli: Cli,
    login: String,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Response<Body> {
    let req = RunnerRequest {
        login_id: Some(login),
        after: resume_after(headers, query),
        ..RunnerRequest::default()
    };
    let conn = match call(paths, user, Op::Events, Some(cli), req).await {
        Ok(c) if c.answer.ok => c,
        Ok(c) => return refused(c.answer.refusal.unwrap_or(Refusal::Internal)),
        Err(e) => return call_failed(e),
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<bytes::Bytes>(32);
    crate::egress::spawn_in_context(async move {
        let mut lines = conn.rest.lines();
        let mut ping = tokio::time::interval(PING);
        ping.tick().await;
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { break };
                    let Ok(e) = serde_json::from_str::<Event>(&line) else { break };
                    if e == Event::End {
                        break;
                    }
                    if let Some(f) = frame(&e) {
                        if tx.send(bytes::Bytes::from(f)).await.is_err() {
                            break;
                        }
                    }
                }
                _ = ping.tick() => {
                    if tx.send(bytes::Bytes::from_static(b": ping\n\n")).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    sse_response(rx)
}

/// The CLIs an owner can run turns on.
fn has_turns(cli: Cli) -> bool {
    matches!(cli, Cli::Claude | Cli::Codex | Cli::Agy)
}

/// The body of Node's internal turn call: the account and exactly what its owner typed (`deny_unknown_fields`).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InternalTurnBody {
    #[serde(rename = "userId")]
    user_id: String,
    prompt: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// Which subscription: `claude` (the default), `codex` or `agy` (Gemini).
    #[serde(default)]
    cli: Option<String>,
}

/// `POST /v1/cli/turn` on the internal store listener (project_store.rs: loopback, `x-noevia-store-token`; slice 3c).
/// Node's chat calls it for a chat on the account's Claude subscription row, with the signed-in person's own account
/// and only the message they typed; Rust-native dispatch will call the same path once the native executor runs chats.
/// The same rules as `POST …/{claude,codex}/turn`: `cliSignIn` and `cliTurns` on (404 otherwise), the body exactly
/// `{userId, prompt, model?, effort?, cli?}` (400 otherwise), and the same SSE answer; the caller going away cancels
/// the turn.
pub async fn internal_turn(app: &App, headers: &HeaderMap, raw: &[u8]) -> Response<Body> {
    if !app.config.cli_sign_in || !app.config.cli_turns {
        return not_found();
    }
    if raw.len() > TURN_BODY_LIMIT {
        return too_large();
    }
    let Ok(b) = serde_json::from_slice::<InternalTurnBody>(raw) else {
        return refused(Refusal::BadRequest);
    };
    if b.user_id.is_empty() || b.user_id.len() > 200 || b.user_id.chars().any(char::is_control) {
        return refused(Refusal::BadRequest);
    }
    // Owner-started only (T2 #3997 H1): Node forwards the browser's own session cookie and nothing else; the turn runs
    // only when that is a browser session of exactly this account. A device or service token's turn carries none.
    let session_role = browser_session_of(app, headers, &b.user_id).await;
    // R5-2: Refuse CLI subscription turns for a Diary-tainted caller before touching the runner. The verified browser
    // session is the caller here; without one nobody is, and any taint of the account refuses.
    let caller = match session_role {
        Some(_) => crate::egress::CredentialScope::BrowserSession,
        None => crate::egress::CredentialScope::Unbound,
    };
    let lineage = crate::hermes_diary_bridge::extract_lineage_header(headers);
    if app
        .egress_source
        .is_context_tainted_async(Some(b.user_id.clone()), caller.clone(), lineage.clone())
        .await
    {
        return crate::hermes_diary_bridge::diary_tainted_refused_response();
    }
    let Some(paths) = app.config.cli_runner.clone() else {
        return unavailable();
    };
    let Some(role) = session_role else {
        return identity::Rejection::Refused(server_auth::Refusal::BrowserOnly).into_response();
    };
    let cli = match b.cli.as_deref() {
        None | Some("claude") => Cli::Claude,
        Some("codex") => Cli::Codex,
        Some("agy") => Cli::Agy,
        Some(_) => return refused(Refusal::BadRequest),
    };
    let capped_effort = if role == server_auth::Role::Admin {
        b.effort
    } else {
        let max_effort = crate::reasoning_settings_routes::read_member_max_effort(app);
        cap_cli_effort(role, b.effort, &max_effort)
    };
    let mut turn = TurnRequest {
        prompt: b.prompt,
        model: b.model,
        effort: capped_effort,
    };
    if !turn.is_valid() {
        return refused(Refusal::BadRequest);
    }
    if switches(app, &b.user_id).is_off(cli.as_str()) {
        return switched_off();
    }
    turn.model = match picked_model(app, &b.user_id, cli, turn.model.take()).await {
        Ok(m) => m,
        Err(res) => return *res,
    };
    let ctx = crate::egress::EgressContext::for_source_with_scope(
        std::sync::Arc::clone(&app.egress_source),
        Some(b.user_id.clone()),
        caller,
        lineage,
    );
    crate::egress::scope_context(ctx, turn_stream(&paths, &b.user_id, cli, turn)).await
}

/// Whether `headers` carry a browser session (a `cowork_session` cookie, never a device or service token) of `user`.
/// Read as a GET on the browser turn path: Node's own gate checked the original request's Origin and CSRF.
/// Enforces the admin-configured member thinking cap for CLI turns (#4202 MED-1, LOW-2).
/// - Admins keep their requested effort untouched.
/// - Non-admins who omit `effort` (`None`) under a `low` cap get `Some("low")`, and under a
///   `default` cap get `Some("medium")`, so the CLI never falls back to an uncapped provider
///   default. Under `high` (or missing/corrupt row = uncapped by design), `None` stays `None`.
/// - Non-admins who send a valid effort above the cap are clamped explicitly to `"low"` or
///   `"medium"` (never `None`). Invalid effort strings pass through so `TurnRequest::is_valid()`
///   still rejects them with 400 Bad Request.
fn cap_cli_effort(
    role: server_auth::Role,
    effort: Option<String>,
    max_effort: &str,
) -> Option<String> {
    if role == server_auth::Role::Admin {
        return effort;
    }
    match effort {
        None => match server_reasoning_settings::cap_effort("high", max_effort) {
            "low" => Some("low".to_owned()),
            "default" => Some("medium".to_owned()),
            _ => None,
        },
        Some(raw) => {
            if !matches!(raw.as_str(), "low" | "medium" | "high" | "xhigh" | "max") {
                return Some(raw);
            }
            let mapped = match raw.as_str() {
                "low" => "low",
                "medium" => "default",
                _ => "high",
            };
            let clamped = server_reasoning_settings::cap_effort(mapped, max_effort);
            if clamped == mapped {
                Some(raw)
            } else if clamped == "default" {
                Some("medium".to_owned())
            } else {
                Some("low".to_owned())
            }
        }
    }
}

async fn browser_session_of(
    app: &App,
    headers: &HeaderMap,
    user: &str,
) -> Option<server_auth::Role> {
    let cookies: Vec<Vec<u8>> = headers
        .get_all(header::COOKIE)
        .iter()
        .map(|v| v.as_bytes().to_vec())
        .collect();
    if cookies.is_empty() {
        return None;
    }
    let creds = server_auth::request::Creds::from_headers(
        "GET",
        cookies.iter().map(|v| ("cookie", v.as_slice())),
    );
    let (layer, user) = (Arc::clone(&app.identity), user.to_owned());
    tokio::task::spawn_blocking(move || {
        layer
            .gate_blocking(&creds, BROWSER_TURN_PATH, identity::now_ms())
            .ok()
            .filter(|id| {
                !id.is_device()
                    && matches!(
                        id.credential,
                        server_auth::identity::Credential::Session { .. }
                    )
                    && id.user.id == user
            })
            .map(|id| id.user.role)
    })
    .await
    .ok()
    .flatten()
}

/// The browser turn path (the session check above reads as a request to it).
const BROWSER_TURN_PATH: &str = "/api/cli-providers/claude/turn";

/// How long the provider listing waits for the runner's answer about Claude (a slow or down runner hides the row).
const LISTING_TIMEOUT: Duration = Duration::from_secs(3);

/// An account id nobody has (accounts are UUIDs).
const NOBODY: &str = "noevia-installed-versions";

/// What the runner says about the programs themselves: for an account it never saw it answers with the version it read
/// when it started, and keeps nothing about it. For a real account a runner may answer with the version saved at that
/// account's last status read, which can be older than the program that runs now. Empty when it does not answer.
async fn installed_facts(paths: &RunnerPaths, cli: Option<Cli>) -> Vec<Facts> {
    let asked = call_within(
        LISTING_TIMEOUT,
        paths,
        NOBODY,
        Op::Status,
        cli,
        RunnerRequest::default(),
    )
    .await;
    match asked {
        Ok(c) if c.answer.ok => c.answer.providers.unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// `f` with the version installed now, where `installed` knows it.
fn as_installed(mut f: Facts, installed: &[Facts]) -> Facts {
    let now = installed.iter().find(|i| i.cli == f.cli);
    if let Some(version) = now.and_then(|i| i.version.clone()) {
        f.version = Some(version);
    }
    f
}

/// The 409 of a turn on a sign-in that has ended, in the words a chat on it already uses (core cli-turn-client.cjs
/// `STOPPED.not_signed_in`).
fn signed_out(cli: Cli) -> Response<Body> {
    let name = match cli {
        Cli::Claude => "Claude",
        Cli::Codex => "ChatGPT",
        Cli::Agy => "Gemini",
        Cli::Freebuff => "Freebuff",
    };
    coded(
        StatusCode::CONFLICT,
        &format!("{name} is signed out. Sign in again in Settings \u{2192} Providers."),
        "not_signed_in",
    )
}

/// What the runner says about `user`'s sign-in to `cli`; `None` when it is down, slow or not set up.
async fn facts_of(app: &App, user: &str, cli: Cli) -> Option<Facts> {
    let paths = app.config.cli_runner.as_ref()?;
    let asked = call_within(
        LISTING_TIMEOUT,
        paths,
        user,
        Op::Status,
        Some(cli),
        RunnerRequest::default(),
    )
    .await;
    match asked {
        Ok(c) if c.answer.ok => c
            .answer
            .providers
            .unwrap_or_default()
            .into_iter()
            .find(|f| f.cli == cli),
        _ => None,
    }
}

/// Whether `user` may see `cli`'s subscription row (sign-in slice 3c): `cliSignIn` on, a runner that answers, and
/// [`no_chat`] has nothing against it. The runner down or slow is `false`.
pub(crate) async fn turns_signed_in(app: &App, user: &str, cli: Cli) -> bool {
    let off = switches(app, user);
    // What needs no runner first: a slow one is not waited for then.
    if !app.config.cli_sign_in || chat_off(app, &off, cli).is_some() {
        return false;
    }
    facts_of(app, user, cli)
        .await
        .is_some_and(|f| no_chat(app, &off, &f).is_ok())
}

/// The model a chat's turn on `cli` runs with: none, or the row's own id (`claude-cli`), is the program's own default;
/// anything else must be one of the account's models ([`models_of`]), or the turn is refused as any unknown model is
/// (409 `chat_model_unavailable`), never run on another one. Not known is not "not in the list": agy names its models
/// only in a turn's session, so between a sign-in and the next turn the pick goes on as it is, and agy itself takes it
/// or ends the turn before the message is sent (agy_turn.rs, `SET_OPTION`; #4686). An account whose sign-in has ended has no models, and is
/// told that instead (409 `not_signed_in`). Every turn path asks here.
async fn picked_model(
    app: &App,
    user: &str,
    cli: Cli,
    model: Option<String>,
) -> Result<Option<String>, Box<Response<Body>>> {
    let Some(model) = model else {
        return Ok(None);
    };
    if crate::provider_routes::cli_row_id(cli) == Some(model.as_str()) {
        return Ok(None);
    }
    let Some(paths) = app.config.cli_runner.as_ref() else {
        return Err(Box::new(unavailable()));
    };
    let one = Some(cli);
    let (facts, installed) = tokio::join!(facts_of(app, user, cli), installed_facts(paths, one));
    let Some(facts) = facts.map(|f| as_installed(f, &installed)) else {
        return Err(Box::new(unavailable()));
    };
    match facts.state.as_str() {
        "signed_in" => {}
        // `unknown`: agy, never signed in here.
        "signed_out" | "needs_attention" | "unknown" => return Err(Box::new(signed_out(cli))),
        "not_installed" => return Err(Box::new(refused(Refusal::NotInstalled))),
        // Being read, or it could not be read: not known to have ended.
        _ => return Err(Box::new(unavailable())),
    }
    let off = switches(app, user);
    let has = match models_of(app, &off, &facts) {
        Some(list) => list.iter().any(|m| m.id == model),
        None => cli == Cli::Agy && app.config.per_chat_model && no_chat(app, &off, &facts).is_ok(),
    };
    if has {
        Ok(Some(model))
    } else {
        Err(Box::new(crate::chat_model::held_response(
            crate::chat_prepare_native::HeldPick::Gone,
        )))
    }
}

/// The refusal of a chat turn whose pick names a model its subscription does not have, before anything is relayed;
/// `None` leaves the turn to core and [`internal_turn`], which checks again. Only for a turn that could run at all: a
/// switched-off or missing row keeps its own answer.
pub(crate) async fn refused_pick(
    app: &App,
    user: &str,
    row: &str,
    model: &str,
) -> Option<Response<Body>> {
    if !app.config.cli_sign_in || !app.config.cli_turns {
        return None;
    }
    let cli = crate::provider_routes::cli_of_row(row)?;
    if switches(app, user).is_off(cli.as_str()) {
        return None;
    }
    picked_model(app, user, cli, Some(model.to_owned()))
        .await
        .err()
        .map(|r| *r)
}

/// The CLIs `user` is signed in to, by the runner's own status for each (the CLI's own status command in the
/// account's private home), for the harness registry (`GET /api/code/harnesses`). Needs only `cliSignIn` and a
/// runner, not the turns flag. A CLI the account switched off is left out (the sign-in itself stays, as in
/// [`turns_signed_in`]). The runner down or slow, or either missing, is no CLI.
pub(crate) async fn signed_in_clis(app: &App, user: &str) -> Vec<Cli> {
    if !app.config.cli_sign_in {
        return Vec::new();
    }
    let Some(paths) = app.config.cli_runner.as_ref() else {
        return Vec::new();
    };
    let off = switches(app, user);
    match call_within(
        LISTING_TIMEOUT,
        paths,
        user,
        Op::Status,
        None,
        RunnerRequest::default(),
    )
    .await
    {
        Ok(c) if c.answer.ok => c
            .answer
            .providers
            .unwrap_or_default()
            .iter()
            .filter(|f| f.state == "signed_in")
            .map(|f| f.cli)
            .filter(|cli| !off.is_off(cli.as_str()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The runner could not wipe an account (unreachable, or it refused).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WipeFailed;

/// Result of a completed CLI account wipe (#4110): local homes are always deleted and the uid is
/// retired, while `revoke_confirmed` / `unconfirmed_revokes` report whether any provider logout failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WipeOutcome {
    pub revoke_confirmed: bool,
    pub unconfirmed_revokes: Vec<Cli>,
}

/// Account deletion (admin_user_routes.rs `cleanup`): every login cancelled, every CLI's own logout,
/// the account's homes deleted and its uid retired. Runs whenever a runner is configured, flag or
/// not, so a flag turned off later cannot leave a deleted account's sign-ins behind.
pub async fn wipe(app: &App, user: &str) -> Result<WipeOutcome, WipeFailed> {
    let Some(paths) = app.config.cli_runner.as_ref() else {
        return Ok(WipeOutcome {
            revoke_confirmed: true,
            unconfirmed_revokes: Vec::new(),
        });
    };
    match call_within(
        WIPE_RUNNER_TIMEOUT,
        paths,
        user,
        Op::Wipe,
        None,
        RunnerRequest::default(),
    )
    .await
    {
        Ok(c) if c.answer.ok => {
            let unconfirmed_revokes = c.answer.unconfirmed_revokes.unwrap_or_default();
            let revoke_confirmed =
                c.answer.revoke_confirmed.unwrap_or(false) && unconfirmed_revokes.is_empty();
            Ok(WipeOutcome {
                revoke_confirmed,
                unconfirmed_revokes,
            })
        }
        _ => Err(WipeFailed),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const QUICK: TurnLimits = TurnLimits {
        ping: Duration::from_secs(60),
        send: Duration::from_millis(100),
        max: Duration::from_secs(60),
    };

    /// Runs `relay` over `input` (the runner's side stays open while `hold`), giving up after 5 s; the frames sent, as
    /// JSON (`null` for a keep-alive).
    async fn relayed(
        input: &str,
        hold: bool,
        limits: TurnLimits,
        cap: usize,
    ) -> (Relayed, Vec<Value>) {
        let (mut runner, ours) = tokio::io::duplex(1 << 20);
        runner.write_all(input.as_bytes()).await.unwrap();
        let _keep = hold.then_some(runner);
        let (tx, mut rx) = tokio::sync::mpsc::channel::<bytes::Bytes>(cap);
        let mut lines = tokio::io::BufReader::new(ours).lines();
        let how = tokio::time::timeout(Duration::from_secs(5), relay(&mut lines, &tx, limits))
            .await
            .expect("relay returns");
        drop(tx);
        let mut frames = Vec::new();
        while let Some(b) = rx.recv().await {
            let text = String::from_utf8(b.to_vec()).unwrap();
            frames.push(
                text.strip_prefix("data: ")
                    .map_or(Value::Null, |d| serde_json::from_str(d.trim_end()).unwrap()),
            );
        }
        (how, frames)
    }

    #[tokio::test]
    async fn a_turn_ends_with_end_and_a_runner_that_stops_without_it_says_interrupted() {
        let ev = r#"{"t":"turn","ev":{"type":"text","text":"hi"}}"#;
        let (how, frames) = relayed(&format!("{ev}\n{{\"t\":\"end\"}}\n"), true, QUICK, 32).await;
        assert_eq!(how, Relayed::Ended);
        assert_eq!(
            frames,
            [
                json!({"t": "turn", "ev": {"type": "text", "text": "hi"}}),
                json!({"t": "end"})
            ]
        );
        // L3: lines that stop with no End (EOF), or a line that does not parse: an end frame with a reason, never
        // silence.
        for input in [format!("{ev}\n"), format!("{ev}\nnot json\n")] {
            let (how, frames) = relayed(&input, false, QUICK, 32).await;
            assert_eq!(how, Relayed::Interrupted, "{input}");
            assert_eq!(frames.len(), 2, "{frames:?}");
            assert_eq!(frames[1], json!({"t": "end", "error": "interrupted"}));
        }
    }

    #[tokio::test]
    async fn a_turn_past_its_limit_ends_too_long() {
        let limits = TurnLimits {
            max: Duration::from_millis(150),
            ..QUICK
        };
        let (how, frames) = relayed("", true, limits, 32).await;
        assert_eq!(how, Relayed::TooLong);
        assert_eq!(frames, [json!({"t": "end", "error": "too_long"})]);
    }

    #[tokio::test]
    async fn a_reader_that_stops_reading_is_gone_within_the_send_limit() {
        // A connected reader that takes nothing: a one-frame channel fills, and the next write gives up after `send`.
        let many: String = (0..50)
            .map(|i| format!("{{\"t\":\"turn\",\"ev\":{{\"type\":\"text\",\"text\":\"{i}\"}}}}\n"))
            .collect();
        let started = std::time::Instant::now();
        let (how, frames) = relayed(&many, true, QUICK, 1).await;
        assert_eq!(how, Relayed::Gone);
        assert_eq!(frames.len(), 1, "only what the channel held");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn turns_are_post_paths_and_take_exactly_three_fields() {
        assert_eq!(
            Target::parse("/api/cli-providers/codex/turn"),
            Some(Target::Turn(Cli::Codex))
        );
        assert_eq!(
            Target::parse("/api/cli-providers/codex/turn/cancel"),
            Some(Target::TurnCancel(Cli::Codex))
        );
        assert_eq!(
            Target::parse("/api/cli-providers/claude/turn"),
            Some(Target::Turn(Cli::Claude))
        );
        assert_eq!(
            Target::parse("/api/cli-providers/claude/turn/cancel"),
            Some(Target::TurnCancel(Cli::Claude))
        );
        assert_eq!(
            Target::parse("/api/cli-providers/agy/turn"),
            Some(Target::Turn(Cli::Agy))
        );
        assert_eq!(
            Target::parse("/api/cli-providers/agy/turn/cancel"),
            Some(Target::TurnCancel(Cli::Agy))
        );
        for bad in [
            "/api/cli-providers/freebuff/turn",
            "/api/cli-providers/claude/turn/x",
            "/api/cli-providers/claude/turns",
        ] {
            assert_eq!(Target::parse(bad), None, "{bad}");
        }
        assert!(Target::Turn(Cli::Claude).takes(&Method::POST));
        assert!(!Target::Turn(Cli::Claude).takes(&Method::GET));
        assert_eq!(Target::TurnCancel(Cli::Claude).allow(), "POST");
        let parse = |v: Value| serde_json::from_value::<TurnBody>(v).is_ok();
        assert!(parse(json!({"prompt": "hi"})));
        assert!(parse(
            json!({"prompt": "hi", "model": "sonnet", "effort": "low"})
        ));
        for extra in ["space", "projectId", "chatId", "diary", "context", "tools"] {
            assert!(!parse(json!({"prompt": "hi", extra: "x"})), "{extra}");
        }
        assert!(!parse(json!({})), "a prompt is needed");
    }

    #[test]
    fn paths_parse_to_their_targets_and_nothing_else() {
        let id = "lg_0123456789abcdef0123456789abcdef";
        assert_eq!(Target::parse("/api/cli-providers"), Some(Target::List));
        assert_eq!(
            Target::parse("/api/cli-providers/claude/refresh"),
            Some(Target::Refresh(Cli::Claude))
        );
        assert_eq!(
            Target::parse(&format!("/api/cli-providers/agy/login/{id}/events")),
            Some(Target::Events(Cli::Agy, id.into()))
        );
        assert_eq!(
            Target::parse(&format!("/api/cli-providers/claude/login/{id}")),
            Some(Target::LoginOne(Cli::Claude, id.into()))
        );
        for bad in [
            "/api/cli-providers/",
            "/api/cli-providers/gemini/login",
            "/api/cli-providers/Claude/login",
            "/api/cli-providers/claude",
            "/api/cli-providers/claude/login/lg_short/events",
            "/api/cli-providers/claude/login/x/y/z",
            "/api/cli-providersx",
        ] {
            assert_eq!(Target::parse(bad), None, "{bad}");
        }
        assert!(owns("/api/cli-providers"));
        assert!(owns("/api/cli-providers/x"));
        assert!(!owns("/api/cli-providersx"));
    }

    #[test]
    fn the_provider_object_masks_the_email_and_has_no_plan_for_agy() {
        let f = Facts {
            cli: Cli::Claude,
            installed: true,
            version: Some("2.1.40".into()),
            state: "signed_in".into(),
            plan: Some("Max".into()),
            email: Some("synthetic.user@example.com".into()),
            checked_at: Some(1),
            login_id: None,
            turns: false,
            models: None,
        };
        let p = provider(&f);
        assert_eq!(p["email"], "s\u{2026}@example.com");
        assert_eq!(p["canSignIn"], true);
        assert_eq!(p["plan"], "Max");
        let mut g = f.clone();
        g.cli = Cli::Agy;
        assert_eq!(provider(&g)["plan"], Value::Null);
        g.cli = Cli::Freebuff;
        assert_eq!(provider(&g)["canSignIn"], false);
    }

    #[test]
    fn sse_frames_carry_the_id_and_nest_the_status() {
        let f = frame(&Event::Url {
            id: 4,
            href: "https://claude.ai/a".into(),
            host: "claude.ai".into(),
        })
        .unwrap();
        let (head, data) = f.split_once("\ndata: ").unwrap();
        assert_eq!(head, "id: 4");
        assert!(data.ends_with("}\n\n"));
        assert_eq!(
            serde_json::from_str::<Value>(data.trim_end()).unwrap(),
            json!({"t": "url", "href": "https://claude.ai/a", "host": "claude.ai"})
        );
        assert!(frame(&Event::Url {
            id: 5,
            href: "https://evil.example.com/".into(),
            host: "claude.ai".into(),
        })
        .is_none());
        let s = frame(&Event::Out {
            id: 1,
            d: "x".into(),
            replay: true,
        })
        .unwrap();
        assert!(s.contains("\"replay\":true"));
    }

    #[test]
    fn apply_logout_revoke_maps_ok_failures_and_fails_closed_when_omitted_4110() {
        let facts = Facts {
            cli: Cli::Claude,
            installed: true,
            version: Some("9.9.9".into()),
            state: "signed_out".into(),
            plan: None,
            email: None,
            checked_at: Some(1),
            login_id: None,
            turns: true,
            models: None,
        };
        // Confirmed -> revokeConfirmed=true, no warning/failure keys.
        let mut ok_v = provider(&facts);
        apply_logout_revoke(
            &mut ok_v,
            Cli::Claude,
            &Answer {
                revoke_confirmed: Some(true),
                ..Answer::ok()
            },
        );
        assert_eq!(ok_v["revokeConfirmed"], json!(true));
        assert!(ok_v.get("revokeWarning").is_none());
        assert!(ok_v.get("revokeFailure").is_none());

        // Each failure kind -> revokeConfirmed=false, exact revokeFailure, plain warning with revoke hint.
        for (kind, expect) in [
            (RevokeFailure::Failed, "failed"),
            (RevokeFailure::TimedOut, "timed_out"),
            (RevokeFailure::Unavailable, "unavailable"),
        ] {
            let mut v = provider(&facts);
            apply_logout_revoke(
                &mut v,
                Cli::Claude,
                &Answer {
                    revoke_confirmed: Some(false),
                    revoke_failure: Some(kind),
                    ..Answer::ok()
                },
            );
            assert_eq!(v["revokeConfirmed"], json!(false));
            assert_eq!(v["revokeFailure"], json!(expect));
            let warn = v["revokeWarning"].as_str().expect("warning string");
            assert!(
                warn.contains("Signed out on this device; the provider did not confirm the revoke")
            );
            assert!(warn.contains("claude.ai"));
        }

        // Legacy runner answer omitting revoke_confirmed -> fails closed to false.
        let mut legacy = provider(&facts);
        apply_logout_revoke(&mut legacy, Cli::Codex, &Answer::ok());
        assert_eq!(legacy["revokeConfirmed"], json!(false));
        assert_eq!(legacy["revokeFailure"], json!("failed"));
        assert!(legacy["revokeWarning"]
            .as_str()
            .unwrap()
            .contains("chatgpt.com"));
    }
}
