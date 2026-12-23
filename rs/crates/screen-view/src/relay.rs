//! One open view: the picture goes down to the page, our own requests go up to the screen.

use crate::ask::Ask;
use crate::page::{greeting, PageReader};
use crate::{Screen, Why};
use futures_util::{SinkExt, StreamExt};
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{handshake::derive_accept_key, Message};
use tokio_tungstenite::WebSocketStream;

/// The page's end of the view.
pub type PageSocket<P> = WebSocketStream<P>;

/// How much of the picture is passed on at a time, and all of it that is ever held.
const PIECE: usize = 64 * 1024;
/// Longest message the page may send. noVNC's are a few dozen bytes.
const FROM_PAGE_MAX: usize = 64 * 1024;
const GOODBYE: Duration = Duration::from_secs(2);

/// The view's tempo.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// Shortest time between two requests to the screen.
    pub between: Duration,
    /// After this long without a word from the screen, ask it for a sign of life, and wait as long once more.
    pub quiet: Duration,
    /// Longest wait for a page that stopped reading, and for a screen that stopped listening.
    pub stuck: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            between: Duration::from_millis(50),
            quiet: Duration::from_secs(10),
            stuck: Duration::from_secs(30),
        }
    }
}

/// `Sec-WebSocket-Accept` for the page's `Sec-WebSocket-Key`.
pub fn accept_key(key: &[u8]) -> String {
    derive_accept_key(key)
}

/// The page's end, over a connection whose WebSocket handshake is already answered.
pub async fn page_socket<P: AsyncRead + AsyncWrite + Unpin>(io: P) -> PageSocket<P> {
    let limits = WebSocketConfig::default()
        .max_message_size(Some(FROM_PAGE_MAX))
        .max_frame_size(Some(FROM_PAGE_MAX))
        .write_buffer_size(0)
        .max_write_buffer_size(4 * PIECE);
    WebSocketStream::from_raw_socket(io, Role::Server, Some(limits)).await
}

/// Closes the page's end, saying why.
pub async fn turn_away<P: AsyncRead + AsyncWrite + Unpin>(mut page: PageSocket<P>, why: Why) {
    let frame = CloseFrame {
        code: CloseCode::from(why.code()),
        reason: "".into(),
    };
    let _ = timeout(GOODBYE, page.send(Message::Close(Some(frame)))).await;
}

/// Shows `screen` on `page` until one of them ends it or `stop` does, and tells the page why it ended.
pub async fn show<S, P>(
    screen: Screen<S>,
    mut page: PageSocket<P>,
    pace: Pace,
    stop: impl Future<Output = Why>,
) -> Why
where
    S: AsyncRead + AsyncWrite + Unpin,
    P: AsyncRead + AsyncWrite + Unpin,
{
    let why = run(screen, &mut page, pace, stop).await;
    turn_away(page, why).await;
    why
}

async fn run<S, P>(
    screen: Screen<S>,
    page: &mut PageSocket<P>,
    pace: Pace,
    stop: impl Future<Output = Why>,
) -> Why
where
    S: AsyncRead + AsyncWrite + Unpin,
    P: AsyncRead + AsyncWrite + Unpin,
{
    let Screen { io, width, height } = screen;
    let (mut from_screen, mut to_screen) = tokio::io::split(io);
    let (mut to_page, mut from_page) = page.split();
    // Each holds one wish at most, so however often the page asks, the screen hears it once.
    let (ready, pulse) = (Notify::new(), Notify::new());

    let picture = async {
        let hello = Message::binary(greeting(width, height));
        if !matches!(timeout(pace.stuck, to_page.send(hello)).await, Ok(Ok(()))) {
            return Why::PageLeft;
        }
        let mut piece = vec![0u8; PIECE];
        let mut asked = false;
        loop {
            // Counted only while waiting for the screen: a slow page doesn't make the screen look dead.
            let n = match timeout(pace.quiet, from_screen.read(&mut piece)).await {
                Ok(Ok(n)) if n > 0 => n,
                Ok(_) => return Why::ScreenClosed,
                Err(_) if asked => return Why::ScreenClosed,
                Err(_) => {
                    asked = true;
                    pulse.notify_one();
                    continue;
                }
            };
            asked = false;
            let part = Message::binary(piece.get(..n).unwrap_or_default().to_vec());
            // Nothing more is read from the screen until the page has taken this.
            if !matches!(timeout(pace.stuck, to_page.send(part)).await, Ok(Ok(()))) {
                return Why::PageLeft;
            }
        }
    };

    let requests = async {
        let mut say = async |ask: Ask| {
            let sent = async {
                to_screen.write_all(&ask.bytes(width, height)).await?;
                to_screen.flush().await
            };
            matches!(timeout(pace.stuck, sent).await, Ok(Ok(())))
        };
        for first in [Ask::Format, Ask::Encodings, Ask::Whole] {
            if !say(first).await {
                return Why::ScreenClosed;
            }
        }
        loop {
            let ask = tokio::select! {
                () = ready.notified() => Ask::Changes,
                () = pulse.notified() => Ask::Pulse,
            };
            if !say(ask).await {
                return Why::ScreenClosed;
            }
            tokio::time::sleep(pace.between).await;
        }
    };

    let answers = async {
        let mut reader = PageReader::default();
        loop {
            match from_page.next().await {
                Some(Ok(Message::Binary(bytes))) => match reader.feed(&bytes) {
                    Ok(0) => {}
                    Ok(_) => ready.notify_one(),
                    Err(_) => return Why::BadPage,
                },
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Text(_) | Message::Frame(_))) => return Why::BadPage,
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Why::PageLeft,
            }
        }
    };

    tokio::select! {
        why = picture => why,
        why = requests => why,
        why = answers => why,
        why = stop => why,
    }
}
