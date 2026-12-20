//! The keeper's HTTP side: the Missions contract, for one caller (the app server) holding one
//! token. The app server does the person's sign-in and administrator checks; the sandbox has no
//! route here at all.
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{HeaderValue, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use sandbox_vault::{Error, Vault};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

const MAX_BODY: usize = 4096;
/// How long an undo waits for a pass (and its self-test) before answering `tool_busy`.
const UNDO_WAIT: Duration = Duration::from_secs(10);
const PREFIX: &str = "/api/missions/";
/// Header carrying the keeper's wall clock in epoch milliseconds so callers can compare
/// `letter.at` on their own clock without cross-host skew (`noevia#4143`).
pub const KEEPER_NOW_HEADER: &str = "x-keeper-now-ms";

pub struct Keeper {
    /// The only one that changes anything; held for a whole pass, self-test included.
    writer: Mutex<Vault>,
    /// A second view of the same folders, so reading never waits for a self-test.
    reader: Mutex<Vault>,
    token: String,
}

impl Keeper {
    #[must_use]
    pub fn new(writer: Vault, reader: Vault, token: String) -> Self {
        Self {
            writer: Mutex::new(writer),
            reader: Mutex::new(reader),
            token,
        }
    }

    /// One look at every tool.
    pub fn pass(&self) {
        self.writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pass();
    }

    fn read<T>(&self, f: impl FnOnce(&Vault) -> T) -> T {
        f(&self.reader.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The writer lock is held for a whole pass, so the head an undo checks cannot move under it.
    fn write_within(&self, wait: Duration) -> Option<MutexGuard<'_, Vault>> {
        let end = Instant::now() + wait;
        loop {
            match self.writer.try_lock() {
                Ok(guard) => return Some(guard),
                Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => return None,
            }
        }
    }
}

fn answer(status: StatusCode, body: &Value) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(body.to_string())));
    *r.status_mut() = status;
    r.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        if let Ok(val) = HeaderValue::from_str(&now.as_millis().to_string()) {
            r.headers_mut().insert(KEEPER_NOW_HEADER, val);
        }
    }
    r
}

/// `{error: sentence, code}`, as the app's agent routes answer.
fn fail(status: StatusCode, code: &str) -> Response<Full<Bytes>> {
    let sentence = match code {
        "not_found" => "Not found.",
        "unauthorized" => "Not allowed.",
        "bad_request" => "The request is not complete or not valid.",
        "key_reused" => "That key was already used for a different undo.",
        "head_moved" => "This tool changed since you looked. Reload and try again.",
        "revert_conflict" => "Later changes build on this one, so it cannot be undone alone.",
        "already_reverted" => "This change is already undone.",
        "not_revertable" => "The first version of a tool cannot be undone.",
        "tool_busy" => "The agent is working on this tool. Try again shortly.",
        _ => "Something went wrong.",
    };
    answer(status, &json!({ "error": sentence, "code": code }))
}

fn not_found() -> Response<Full<Bytes>> {
    fail(StatusCode::NOT_FOUND, "not_found")
}

fn failed(error: &Error) -> Response<Full<Bytes>> {
    let conflict = |code| fail(StatusCode::CONFLICT, code);
    match error {
        Error::NotFound => not_found(),
        Error::HeadMoved => conflict("head_moved"),
        Error::RevertConflict => conflict("revert_conflict"),
        Error::AlreadyReverted => conflict("already_reverted"),
        Error::NotRevertable => conflict("not_revertable"),
        Error::ToolBusy => conflict("tool_busy"),
        Error::KeyReused => fail(StatusCode::BAD_REQUEST, "key_reused"),
        Error::BadCursor => fail(StatusCode::BAD_REQUEST, "bad_request"),
        Error::Io(e) => {
            eprintln!("{}", json!({ "keeper_error": e.kind().to_string() }));
            fail(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

fn ok(value: &impl serde::Serialize) -> Response<Full<Bytes>> {
    match serde_json::to_value(value) {
        Ok(v) => answer(StatusCode::OK, &v),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

/// Constant time over the given value's length.
fn token_matches(given: &[u8], token: &str) -> bool {
    let want = token.as_bytes();
    let mut diff = given.len() ^ want.len();
    for (i, b) in given.iter().enumerate() {
        diff |= usize::from(b ^ want.get(i % want.len().max(1)).copied().unwrap_or(0));
    }
    !want.is_empty() && diff == 0
}

fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

enum Ask {
    Letters {
        cursor: Option<String>,
        limit: usize,
    },
    Letter {
        id: String,
    },
    Tools,
    History {
        tool: String,
        before: Option<String>,
        limit: usize,
    },
    Files {
        tool: String,
        sha: String,
    },
    Revert {
        tool: String,
    },
}

fn parse(method: &Method, path: &str, query: &str) -> Option<Ask> {
    let rest = path.strip_prefix(PREFIX)?;
    let segments: Vec<&str> = rest.split('/').collect();
    let limit = param(query, "limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let before = param(query, "before");
    match (method, segments.as_slice()) {
        (&Method::GET, ["letters"]) => Some(Ask::Letters {
            cursor: param(query, "cursor").map(str::to_owned),
            limit,
        }),
        (&Method::GET, ["letters", id]) => Some(Ask::Letter {
            id: (*id).to_owned(),
        }),
        (&Method::GET, ["tools"]) => Some(Ask::Tools),
        (&Method::GET, ["tools", tool, "commits"]) => Some(Ask::History {
            tool: (*tool).to_owned(),
            before: before.map(str::to_owned),
            limit,
        }),
        (&Method::GET, ["tools", tool, "commits", sha]) => Some(Ask::Files {
            tool: (*tool).to_owned(),
            sha: (*sha).to_owned(),
        }),
        (&Method::POST, ["tools", tool, "revert"]) => Some(Ask::Revert {
            tool: (*tool).to_owned(),
        }),
        _ => None,
    }
}

fn run(keeper: &Keeper, ask: Ask, body: &[u8]) -> Response<Full<Bytes>> {
    match ask {
        Ask::Letters { cursor, limit } => {
            match keeper.read(|v| v.letters(cursor.as_deref(), limit)) {
                Ok((letters, next)) => ok(&json!({ "letters": letters, "next": next })),
                Err(e) => failed(&e),
            }
        }
        Ask::Letter { id } => match keeper.read(|v| v.letter(&id)) {
            Some(letter) => ok(&letter),
            None => not_found(),
        },
        Ask::Tools => ok(&json!({ "tools": keeper.read(Vault::tools) })),
        Ask::History {
            tool,
            before,
            limit,
        } => match keeper.read(|v| v.history(&tool, before.as_deref(), limit)) {
            Ok(history) => ok(&history),
            Err(e) => failed(&e),
        },
        Ask::Files { tool, sha } => match keeper.read(|v| v.files(&tool, &sha)) {
            Ok(files) => ok(&json!({ "sha": sha, "files": files })),
            Err(e) => failed(&e),
        },
        Ask::Revert { tool } => {
            let parsed: Option<Value> = serde_json::from_slice(body).ok();
            let text = |name: &str| parsed.as_ref()?.get(name)?.as_str();
            let sha = text("sha").filter(|s| sandbox_vault::git::is_sha(s));
            let head = text("expectHead").filter(|s| sandbox_vault::git::is_sha(s));
            let key = text("key").filter(|k| sandbox_vault::is_key(k));
            let (Some(sha), Some(head), Some(key)) = (sha, head, key) else {
                return fail(StatusCode::BAD_REQUEST, "bad_request");
            };
            let Some(mut writer) = keeper.write_within(UNDO_WAIT) else {
                return failed(&Error::ToolBusy);
            };
            match writer.revert(&tool, sha, head, key) {
                Ok(done) => ok(&done),
                Err(e) => failed(&e),
            }
        }
    }
}

async fn handle(keeper: Arc<Keeper>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    let given = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "));
    if !given.is_some_and(|g| token_matches(g, &keeper.token)) {
        return fail(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Some(ask) = parse(
        req.method(),
        req.uri().path(),
        req.uri().query().unwrap_or_default(),
    ) else {
        return not_found();
    };
    let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return fail(StatusCode::PAYLOAD_TOO_LARGE, "bad_request"),
    };
    tokio::task::spawn_blocking(move || run(&keeper, ask, &body))
        .await
        .unwrap_or_else(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
}

/// Serve `listener` until the process ends.
pub async fn serve(listener: TcpListener, keeper: Arc<Keeper>) {
    let connections = Arc::new(Semaphore::new(32));
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&connections).try_acquire_owned() else {
            continue;
        };
        let keeper = Arc::clone(&keeper);
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |req| {
                let keeper = Arc::clone(&keeper);
                async move { Ok::<_, Infallible>(handle(keeper, req).await) }
            });
            let serving = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(stream), service);
            let _ = tokio::time::timeout(Duration::from_secs(300), serving).await;
        });
    }
}
