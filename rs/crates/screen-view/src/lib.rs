//! Watching another computer's screen from a browser page, for a server that sits between the two.
//!
//! The screen side speaks VNC (RFB 3.8) inside TLS (`X509Vnc`); the page side is a WebSocket read by noVNC.
//!
//! **Watch-only is how it is built, not a filter that could miss something.** This server is the only viewer
//! the screen sees, and it never passes a message on:
//!
//! - Everything written to the screen comes from [`ask::Ask`]: five fixed messages, none of which can carry a
//!   key, a pointer or a clipboard. The only numbers in them are the screen's own size.
//! - What the page sends is read by [`page::PageReader`], whose whole answer is "the page is ready for the next
//!   picture" or "that is not a message we know". Keys, pointer moves and clipboard text are counted off and
//!   dropped; no byte of them is kept.
//! - What the screen sends goes to the page as it comes, undecoded, one piece at a time: a slow page makes this
//!   server stop reading, not collect. Nothing of it is stored or logged.
//!
//! No socket is opened here: the caller connects and hands over the two streams.

pub mod ask;
pub mod page;
pub mod pin;
mod relay;
mod vnc;

pub use relay::{accept_key, page_socket, show, turn_away, Pace, PageSocket};
pub use vnc::{pinned, sign_in, Password, Screen};

/// Why a view ended, or never began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The computer did not answer.
    Unreachable,
    /// It answered, but its certificate, its way of signing in or our password did not fit.
    Refused,
    /// The computer ended the view, or went silent.
    ScreenClosed,
    /// Too many views are open already.
    TooMany,
    /// The person may no longer watch (signed out, demoted), or the hour is over.
    Ended,
    /// The page went away, or stopped reading.
    PageLeft,
    /// The page sent something that is not a viewer's message.
    BadPage,
}

impl Why {
    /// The WebSocket close code the page reads the reason from.
    pub fn code(self) -> u16 {
        match self {
            Why::Unreachable => 4001,
            Why::Refused => 4002,
            Why::ScreenClosed => 4003,
            Why::TooMany => 4004,
            Why::Ended => 4005,
            Why::PageLeft => 1000,
            Why::BadPage => 1008,
        }
    }

    /// One fixed word for the log.
    pub fn word(self) -> &'static str {
        match self {
            Why::Unreachable => "unreachable",
            Why::Refused => "refused",
            Why::ScreenClosed => "screen-closed",
            Why::TooMany => "too-many",
            Why::Ended => "ended",
            Why::PageLeft => "page-left",
            Why::BadPage => "bad-page",
        }
    }
}
