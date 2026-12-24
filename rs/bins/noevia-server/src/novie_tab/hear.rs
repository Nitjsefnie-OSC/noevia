//! Speaking into the message box (`POST /api/novie-tab/hear`, off unless `NOEVIA_NOVIE_HEAR=1`; docs/novie-tab.md).
//!
//! His voice goes to a listening service on his own machine and comes back as words for the box. He reads them and
//! sends them himself; nothing here says a word to her.
//!
//! - The same gate as the rest of the tab (the caller asked `knock` and `who`), and the chat must be open: her door is
//!   asked whether it still is, before a byte of sound goes on.
//! - One form of sound only, made by the page: 16 kHz, one channel, 16 bit, no header. Nothing is decoded here.
//! - A key of its own, for a program of its own, under an account of its own: `ssh` with the arguments of [`Line`].
//!   Not her door's key, and nothing of her door can be reached with it.
//! - Sound and words are in memory only. Neither is in a log, an error or a `Debug` output.

use super::door::{self, new_uuid, Ask, Event, Line, Pass, Refusal};
use super::{need, only, place, who, App};
use crate::reply;
use axum::body::Body;
use axum::http::{header, HeaderMap, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;
use server_auth::Creds;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::Semaphore;
use tokio::time::timeout;

/// `1` turns it on; unset, empty or `0` is off.
pub const ENABLE_ENV: &str = "NOEVIA_NOVIE_HEAR";
/// `<user>@<private address>:<port>` of the listening service. Never a name.
pub const AT_ENV: &str = "NOEVIA_NOVIE_HEAR_AT";
/// Absolute path of its private key: not the one of her door.
pub const KEY_FILE_ENV: &str = "NOEVIA_NOVIE_HEAR_KEY_FILE";
/// Absolute path of a file with one line: `novie-hear ssh-ed25519 <key>`.
pub const HOST_KEY_FILE_ENV: &str = "NOEVIA_NOVIE_HEAR_HOST_KEY_FILE";
/// How long to wait for the words (milliseconds; unset: [`WAIT`], or [`WAIT_AFTER_REST`]). Tests shorten it.
pub const WAIT_ENV: &str = "NOEVIA_NOVIE_HEAR_WAIT_MS";
/// How long his sound may take to arrive (milliseconds; unset: [`ARRIVES`]). Tests shorten it.
pub const ARRIVES_ENV: &str = "NOEVIA_NOVIE_HEAR_ARRIVES_MS";

/// The flag in `GET /api/features`, for that one account.
pub const FLAG: &str = "novieHears";
/// The name the pinned host key is filed under.
pub const HOST_ALIAS: &str = "novie-hear";
/// Two minutes of 16 kHz, one channel, 16 bit.
pub const LONGEST_SOUND: usize = 120 * 16_000 * 2;
/// The page itself gives up after two minutes. A phone that has lost its network must not keep the one place longer.
const ARRIVES: Duration = Duration::from_secs(130);
const WAIT: Duration = Duration::from_secs(10);
/// The service forgets its model after ten quiet minutes and needs a few seconds to load it again.
const WAIT_AFTER_REST: Duration = Duration::from_secs(20);
const REST: Duration = Duration::from_secs(9 * 60);
/// Two minutes of the fastest speech are a few thousand letters.
const LONGEST_LINE: u64 = 64 * 1024;

#[derive(Clone)]
pub struct Hear {
    line: Line,
    arrives: Duration,
    wait: Option<Duration>,
    /// When it last answered with words.
    last: Arc<Mutex<Option<Instant>>>,
    /// He has one voice.
    one: Arc<Semaphore>,
}

impl Hear {
    pub fn read(
        value: &impl Fn(&str) -> String,
        door: &Line,
        path: Option<String>,
    ) -> Result<Option<Hear>, String> {
        match value(ENABLE_ENV).as_str() {
            "" | "0" => return Ok(None),
            "1" => {}
            _ => return Err(format!("{ENABLE_ENV}: expected 0, 1 or empty")),
        }
        let line = super::line(
            value,
            [AT_ENV, KEY_FILE_ENV, HOST_KEY_FILE_ENV],
            HOST_ALIAS,
            path,
        )?;
        // A fault in reading somebody's sound must not end where her things are.
        if line.key_file == door.key_file {
            return Err(format!("{KEY_FILE_ENV}: not the key of her door"));
        }
        if line.user == door.user && line.at == door.at {
            return Err(format!("{AT_ENV}: not the account of her door"));
        }
        let time = |name: &str, most: u64| match value(name).as_str() {
            "" => Ok(None),
            v => match v.parse::<u64>() {
                Ok(ms) if (100..=most).contains(&ms) => Ok(Some(Duration::from_millis(ms))),
                _ => Err(format!("{name}: want 100 to {most} milliseconds")),
            },
        };
        let arrives = time(ARRIVES_ENV, 130_000)?.unwrap_or(ARRIVES);
        let wait = time(WAIT_ENV, 60_000)?;
        Ok(Some(Hear {
            line,
            arrives,
            wait,
            last: Arc::default(),
            one: Arc::new(Semaphore::new(1)),
        }))
    }

    fn wait(&self) -> Duration {
        let last = self.last.lock().ok().and_then(|l| *l);
        self.wait.unwrap_or(match last {
            Some(at) if at.elapsed() < REST => WAIT,
            _ => WAIT_AFTER_REST,
        })
    }

    #[cfg(test)]
    pub fn arguments(&self) -> Vec<String> {
        self.line.arguments(HOST_ALIAS)
    }
}

/// Why there are no words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    TooLong,
    BadRequest,
    /// Two are being listened to already, or he is.
    Busy,
    /// The machine needs its memory for something else.
    NoRoom,
    /// A fault inside the service.
    Broken,
    /// It is not there: no line, a line that breaks, nothing in time, or an answer this version does not know.
    Lost,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Why::TooLong => "too_long",
            Why::BadRequest => "bad_request",
            Why::Busy => "busy",
            Why::NoRoom => "no_room",
            Why::Broken => "broken",
            Why::Lost => "lost",
        }
    }

    pub fn for_page(self) -> Response<Body> {
        let status = match self {
            Why::TooLong => StatusCode::PAYLOAD_TOO_LARGE,
            Why::BadRequest => StatusCode::BAD_REQUEST,
            Why::Busy => StatusCode::TOO_MANY_REQUESTS,
            Why::NoRoom | Why::Broken | Why::Lost => StatusCode::SERVICE_UNAVAILABLE,
        };
        reply::json(
            status,
            &json!({"event": "error", "code": self.word()}),
            true,
        )
    }
}

/// Her door said no (locked, not there), or nobody could listen.
pub enum Not {
    Door(Refusal),
    Heard(Why),
}

impl From<Refusal> for Not {
    fn from(why: Refusal) -> Self {
        Not::Door(why)
    }
}
impl From<Why> for Not {
    fn from(why: Why) -> Self {
        Not::Heard(why)
    }
}

pub async fn serve(
    app: &Arc<App>,
    settings: &super::Settings,
    pass: Option<Pass>,
    creds: &Creds,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response<Body>, Not> {
    let hear = settings.hear.as_ref().ok_or(Why::Broken)?;
    let pass = need(pass)?;
    let plain = headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes() == b"application/octet-stream");
    if !plain {
        return Err(Why::BadRequest.into());
    }
    let _one = Arc::clone(&hear.one)
        .try_acquire_owned()
        .map_err(|_| Why::Busy)?;
    // Broken off, or no end in sight: the same, and the place is free again.
    let read = crate::account_routes::read_body(body, LONGEST_SOUND);
    let read = timeout(hear.arrives, read).await;
    let read = read.unwrap_or(Err(())).map_err(|()| Why::BadRequest)?;
    if read.over {
        return Err(Why::TooLong.into());
    }
    let sound = read.bytes;
    if sound.is_empty() || sound.len() % 2 != 0 {
        return Err(Why::BadRequest.into());
    }
    open(settings, &pass).await?;
    let text = timeout(hear.wait(), listen(&hear.line, &sound))
        .await
        .unwrap_or(Err(Why::Lost))?;
    if let Ok(mut last) = hear.last.lock() {
        *last = Some(Instant::now());
    }
    // Signed out, or no longer him, while it was being written down: the words are for nobody.
    if who(app, creds, super::PREFIX).await.is_none() {
        return Err(need(None).err().unwrap_or(Refusal::Odd).into());
    }
    Ok(reply::json(StatusCode::OK, &json!({"text": text}), true))
}

/// Only her door knows whether an unlock still counts.
async fn open(settings: &super::Settings, pass: &Pass) -> Result<(), Refusal> {
    let _place = place(&settings.shorts).await?;
    let ask = Ask::new("status", json!({"pass": pass.secret()}));
    match only(door::once(settings, ask).await?)? {
        Event::State { unlocked: true, .. } => Ok(()),
        Event::State { .. } => Err(need(None).err().unwrap_or(Refusal::Odd)),
        _ => Err(Refusal::Odd),
    }
}

/// One line that says how much comes, the sound, one line back.
async fn listen(line: &Line, sound: &[u8]) -> Result<String, Why> {
    let mut ssh = line.start(HOST_ALIAS).map_err(|_| Why::Lost)?;
    let (Some(to), Some(from)) = (ssh.stdin.take(), ssh.stdout.take()) else {
        return Err(Why::Lost);
    };
    let id = new_uuid();
    let head = json!({"v": 1, "id": id, "do": "hear", "bytes": sound.len()});
    let say = say(to, format!("{head}\n"), sound);
    let answer = answer(from);
    tokio::pin!(say, answer);
    // It may say no before it has taken all of the sound, so both go on side by side.
    let said = tokio::select! {
        early = &mut answer => early,
        () = &mut say => answer.await,
    };
    words(&said?, &id)
}

/// A line that breaks shows in the answer that never comes.
async fn say(mut to: ChildStdin, head: String, sound: &[u8]) {
    if to.write_all(head.as_bytes()).await.is_ok() && to.write_all(sound).await.is_ok() {
        let _ = to.shutdown().await;
    }
}

async fn answer(from: ChildStdout) -> Result<Vec<u8>, Why> {
    let mut said = Vec::new();
    BufReader::new(from)
        .take(LONGEST_LINE)
        .read_until(b'\n', &mut said)
        .await
        .map_err(|_| Why::Lost)?;
    match said.last() {
        Some(b'\n') => Ok(said),
        // Broken off, never there, or longer than any answer.
        _ => Err(Why::Lost),
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Said {
    Text {
        v: u64,
        id: String,
        text: String,
    },
    Error {
        v: u64,
        id: Option<String>,
        code: String,
    },
}

/// A sign that nobody can see, or that turns the reading direction. The joiners some scripts need stay.
fn unseen(c: char) -> bool {
    (c.is_control() && c != '\n')
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

fn words(line: &[u8], id: &str) -> Result<String, Why> {
    match serde_json::from_slice(line).map_err(|_| Why::Lost)? {
        // Foreign text: the page shows it as plain text, in a box. Signs that nobody can see stay out of it.
        Said::Text { v: 1, id: of, text } if of == id => Ok(text
            .chars()
            .filter(|c| !unseen(*c))
            .collect()),
        Said::Error { v: 1, id: of, code } if of.as_deref().is_none_or(|of| of == id) => {
            Err(match code.as_str() {
                "too_long" => Why::TooLong,
                "bad_request" => Why::BadRequest,
                "busy" => Why::Busy,
                "no_room" => Why::NoRoom,
                "broken" => Why::Broken,
                _ => Why::Lost,
            })
        }
        _ => Err(Why::Lost),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn it_gets_more_time_after_a_rest() {
        let hear = Hear {
            line: Line {
                user: "x".into(),
                at: "127.0.0.1:1".parse().unwrap(),
                key_file: "/x".into(),
                host_key_file: "/x".into(),
                path: String::new(),
            },
            arrives: ARRIVES,
            wait: None,
            last: Arc::default(),
            one: Arc::new(Semaphore::new(1)),
        };
        assert_eq!(hear.wait(), Duration::from_secs(20));
        *hear.last.lock().unwrap() = Some(Instant::now());
        assert_eq!(hear.wait(), Duration::from_secs(10));
        if let Some(long_ago) = Instant::now().checked_sub(Duration::from_secs(600)) {
            *hear.last.lock().unwrap() = Some(long_ago);
            assert_eq!(hear.wait(), Duration::from_secs(20));
        }
    }

    #[test]
    fn one_line_for_this_request_and_nothing_else() {
        let read = |line: &str| words(line.as_bytes(), "x");
        assert_eq!(
            read(
                r#"{"v":1,"id":"x","event":"text","text":"Water the\u0000 lemon\u202e tree\u200b.","seconds":2.0}"#
            ),
            Ok("Water the lemon tree.".into())
        );
        assert_eq!(
            read(r#"{"v":1,"id":"x","event":"text","text":""}"#),
            Ok(String::new())
        );
        for (line, why) in [
            (
                r#"{"v":1,"id":"y","event":"text","text":"another"}"#,
                Why::Lost,
            ),
            (r#"{"v":1,"event":"text","text":"nobody's"}"#, Why::Lost),
            (r#"{"v":2,"id":"x","event":"text","text":"new"}"#, Why::Lost),
            (
                r#"{"v":1,"id":"x","event":"error","code":"busy"}"#,
                Why::Busy,
            ),
            (
                r#"{"v":1,"id":null,"event":"error","code":"bad_request"}"#,
                Why::BadRequest,
            ),
            (
                r#"{"v":1,"id":"y","event":"error","code":"busy"}"#,
                Why::Lost,
            ),
            (
                r#"{"v":1,"id":"x","event":"error","code":"no_room"}"#,
                Why::NoRoom,
            ),
            (
                r#"{"v":1,"id":"x","event":"error","code":"too_long"}"#,
                Why::TooLong,
            ),
            (
                r#"{"v":1,"id":"x","event":"error","code":"something new"}"#,
                Why::Lost,
            ),
            (
                r#"{"v":1,"id":"x","event":"error","code":"broken"}"#,
                Why::Broken,
            ),
            ("words without a form", Why::Lost),
        ] {
            assert_eq!(read(line), Err(why), "{line}");
        }
    }
}
