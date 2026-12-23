//! Taking over Novie's computer from the app (`GET /api/novie-screen/hand`, a WebSocket), for the person who may
//! watch it. This server carries messages and decides nothing: a small program on that computer (`bins/novie-hand`)
//! asks for the passkey, checks it, counts the time and ends it. There is no password for it here, and nothing that
//! could stand in for the person's touch.
//!
//! - The door is the one of `novie_screen.rs`: same account, same checks, asked again while it is open. For
//!   everybody else the address does not exist.
//! - What the passkey signs is made here from the hand's bytes (`screen_hand::wire::to_sign`), so the signature is good
//!   for taking over and for nothing else. The bytes themselves never reach the browser.
//! - Every message is read, checked and written anew in both directions; no bytes are passed on as they came.
//! - **While the account's Diary lock is on, nothing goes out.** The address is on no list of exceptions, so the
//!   general gate refuses it; and the lock is asked again before each single message, so one that comes on in the
//!   middle ends the hold before the next key.
//! - Logged: one fixed word and the seconds. Never a key, a text or a place.

use crate::novie_screen::{Inside, Page};
use crate::{egress, App};
use futures_util::{SinkExt, StreamExt};
use screen_hand::wire::{to_sign, FromHand, Reader, ToHand, Wire};
use screen_view::Why;
use server_auth::Creds;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

pub const PATH: &str = "/api/novie-screen/hand";
/// The flag in `GET /api/features` that shows "Take over", for that one account.
pub const FLAG: &str = "workspaceNovieHand";

/// Longest wait for either side to take a message.
const STUCK: Duration = Duration::from_secs(10);

/// What this server itself has to say about the end. The hand's own words are `screen_hand::wire::Over`.
const DIARY: &str = "diary";
const UNREACHABLE: &str = "unreachable";
const NOT_HER: &str = "not-her";
const BUSY: &str = "busy";
const ENDED: &str = "ended";
const LINE_LOST: &str = "line-lost";
const PAGE_LEFT: &str = "page-left";
const BAD: &str = "bad";

/// Carries one attempt from the first word to the last. Returns the word for the log.
pub(crate) async fn carry(app: &Arc<App>, creds: &Creds, mut page: Page) -> &'static str {
    let word = attempt(app, creds, &mut page).await;
    // The line to the hand is closed by now, and with it the hold: only then is the page told.
    let _ = tell(&mut page, &serde_json::json!({ "over": word })).await;
    screen_view::turn_away(page, Why::PageLeft).await;
    word
}

async fn attempt(app: &Arc<App>, creds: &Creds, page: &mut Page) -> &'static str {
    let settings = app.config.novie_screen.as_ref();
    let Some((settings, hand)) = settings.and_then(|s| Some((s, s.hand.as_ref()?))) else {
        return ENDED;
    };
    let Ok(_place) = Arc::clone(&hand.callers).try_acquire_owned() else {
        return BUSY;
    };
    if locked().await {
        return DIARY;
    }
    let line = match settings.reach(hand.at).await {
        Ok(line) => line,
        Err(Why::Refused) => return NOT_HER,
        Err(_) => return UNREACHABLE,
    };
    tokio::select! {
        word = both_ways(line, page) => word,
        () = settings.until_over(app, creds) => ENDED,
    }
}

/// Whether this account's Diary lock is on. Unclear counts as on.
async fn locked() -> bool {
    egress::check_external_egress_allowed_async().await.is_err()
}

async fn both_ways(line: Inside, page: &mut Page) -> &'static str {
    let (mut from_hand, mut to_hand) = tokio::io::split(line);
    let mut reader = Reader::<FromHand>::default();
    let mut piece = [0u8; 4096];
    loop {
        tokio::select! {
            said = page.next() => {
                let message = match said {
                    Some(Ok(Message::Binary(bytes))) => match ToHand::only(&bytes) {
                        Ok(message) => message,
                        Err(_) => return BAD,
                    },
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Text(_) | Message::Frame(_))) => return BAD,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return PAGE_LEFT,
                };
                if locked().await {
                    return DIARY;
                }
                let bytes = zeroize::Zeroizing::new(message.bytes());
                let sent = async {
                    to_hand.write_all(&bytes).await?;
                    to_hand.flush().await
                };
                if !matches!(timeout(STUCK, sent).await, Ok(Ok(()))) {
                    return LINE_LOST;
                }
            }
            read = from_hand.read(&mut piece) => {
                match read {
                    Ok(n) if n > 0 => reader.feed(piece.get(..n).unwrap_or_default()),
                    _ => return LINE_LOST,
                }
                loop {
                    let message = match reader.next_message() {
                        Ok(Some(message)) => message,
                        Ok(None) => break,
                        Err(_) => return BAD,
                    };
                    let said = match message {
                        FromHand::Offer(offer) => serde_json::json!({ "offer": {
                            "challenge": passkey::b64::from_buffer(&to_sign(&offer.challenge)),
                            "rpId": offer.rp_id,
                            "passkeys": offer.passkeys,
                        }}),
                        FromHand::Yours { idle } => serde_json::json!({ "yours": idle }),
                        FromHand::Soon(left) => serde_json::json!({ "soon": left }),
                        FromHand::Over(why) => return why.word(),
                    };
                    if !tell(page, &said).await {
                        return PAGE_LEFT;
                    }
                }
            }
        }
    }
}

async fn tell(page: &mut Page, said: &serde_json::Value) -> bool {
    let sent = page.send(Message::text(said.to_string()));
    matches!(timeout(STUCK, sent).await, Ok(Ok(())))
}
