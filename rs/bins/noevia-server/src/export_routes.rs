//! M4 (permanent since #1071, sbstndalton/noevia#1315): the front answers `GET /api/export/conversations` itself, as core
//! routes/export.cjs does:
//!
//! 1. Node's request gate first (server-auth: session, origin, device-token limits) on the exact
//!    pathname Node matches; a refused request reads nothing.
//! 2. The signed-in user's own files only ([`server_export::route::export`], from the user id the
//!    gate returned), built at one clock reading (`when`) that also names the file.
//! 3. A download is audited before it is sent: `export.conversations`, actor and target the user,
//!    detail `{"bytes":N}`, `created_at` = now, appended to cowork.db's audit_events as core
//!    auth.cjs `audit` appends it. A failed append is Node's 500 and nothing is sent.
//! 4. 200 `application/zip` with Node's Content-Length, Content-Disposition and Cache-Control; more
//!    chats than an export holds is a 413 `{"error": …}`, neither audited nor sent; a failure is 500.
//!
//! Every other method (Node's 405), a trailing slash and every other path stay Node's. Exports are built
//! one at a time (Node builds them synchronously, one at a time too). A ZIP over a few MiB is a
//! temporary file without a name, which the body sends a block at a time (sbstndalton/noevia#4507).
//!
//! That file takes up to a GiB of the drive everybody's chats are on, so each export has a place ([`Exports`]) from
//! before it is built until its body is dropped: one for a user (else 429) and [`PLACES`] in all (else 503), both
//! with Retry-After. A reader that takes nothing for a minute loses the connection, and with it the file and the
//! place ([`crate::serve::Download`]). An export that would use up the drive's reserve is a 507. Each of the three
//! refusals has a `code`, by which the page says it in the reader's language.

use crate::identity;
use crate::reply;
use crate::App;
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use server_export::assemble::Limits;
use server_export::disk::Space;
use server_export::route::{export_on, Outcome};
use server_export::SpooledData;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

/// The route (exact pathname; routes.toml).
pub const ROUTE: &str = "/api/export/conversations";

/// The audit action core routes/export.cjs records.
pub const AUDIT_ACTION: &str = "export.conversations";

/// The exports being built or sent at once, of all users together.
pub const PLACES: usize = 3;

/// The places of the running exports.
pub struct Exports {
    /// The users who have one.
    users: Arc<Mutex<HashSet<String>>>,
    /// One is built at a time.
    building: Arc<tokio::sync::Semaphore>,
    /// The room on the drive.
    space: Space,
}

/// Why there is no place.
#[derive(Debug, PartialEq, Eq)]
enum Taken {
    Own,
    All,
}

/// One export's place, free again when this is dropped.
#[derive(Debug)]
struct Place {
    users: Arc<Mutex<HashSet<String>>>,
    user: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut users = self.users.lock().unwrap_or_else(PoisonError::into_inner);
        users.remove(&self.user);
    }
}

impl Exports {
    pub fn new(space: Space) -> Self {
        Exports {
            users: Arc::default(),
            building: Arc::new(tokio::sync::Semaphore::new(1)),
            space,
        }
    }

    fn place(&self, user: &str) -> Result<Place, Taken> {
        let mut users = self.users.lock().unwrap_or_else(PoisonError::into_inner);
        if users.contains(user) {
            return Err(Taken::Own);
        }
        if users.len() >= PLACES {
            return Err(Taken::All);
        }
        users.insert(user.to_owned());
        Ok(Place {
            users: Arc::clone(&self.users),
            user: user.to_owned(),
        })
    }
}

/// What the blocking part produced.
enum Done {
    Zip {
        zip: server_export::Spool,
        len: u64,
        day: String,
        /// Last, so the file is gone before the place is free.
        place: Place,
    },
    TooLarge(String),
    NoSpace,
    Internal,
}

/// The audit row (core auth.cjs `audit(action, actor, actor, { bytes })`).
fn audit(app: &App, user: &str, bytes: u64) -> Result<(), server_store::StoreError> {
    let detail = format!("{{\"bytes\":{bytes}}}");
    let at = identity::now_ms();
    app.writes.writer()?.write(|tx| {
        tx.execute(
            "INSERT INTO audit_events(actor_user_id,target_user_id,action,detail,created_at) VALUES(?1,?2,?3,?4,?5)",
            server_store::rusqlite::params![user, user, AUDIT_ACTION, detail, at],
        )?;
        Ok(())
    })
}

/// The ZIP as a body, at most [`BLOCK`] of a file in memory at a time.
struct Zip {
    rest: Rest,
    left: u64,
    _place: Place,
}

enum Rest {
    Memory(bytes::Bytes),
    File(tokio::fs::File),
}

const BLOCK: usize = 256 * 1024;

impl Drop for Zip {
    /// Sent or abandoned (a closed connection): the ZIP is freed, so give the heap back (#1833).
    fn drop(&mut self) {
        self.rest = Rest::Memory(bytes::Bytes::new());
        server_export::route::return_memory();
    }
}

impl http_body::Body for Zip {
    type Data = bytes::Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        use std::task::{ready, Poll};
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let block = match &mut self.rest {
            Rest::Memory(bytes) => bytes.split_to(BLOCK.min(bytes.len())),
            Rest::File(file) => {
                let mut block = vec![0u8; BLOCK];
                let mut buf = tokio::io::ReadBuf::new(&mut block);
                let read = tokio::io::AsyncRead::poll_read(std::pin::Pin::new(file), cx, &mut buf);
                let got = match ready!(read) {
                    Ok(()) => buf.filled().len(),
                    Err(e) => return Poll::Ready(Some(Err(e))),
                };
                block.truncate(got);
                bytes::Bytes::from(block)
            }
        };
        if block.is_empty() {
            // Shorter than its length says: the connection is cut, never ended as if whole.
            let e = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
            return Poll::Ready(Some(Err(e)));
        }
        self.left = self.left.saturating_sub(block.len() as u64);
        Poll::Ready(Some(Ok(http_body::Frame::data(block))))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.left)
    }
}

/// The 200 reply: index.cjs's security headers, then routes/export.cjs's writeHead.
fn download(zip: server_export::Spool, len: u64, day: &str, place: Place) -> Response<Body> {
    let Ok(disposition) = HeaderValue::from_str(&format!(
        "attachment; filename=\"noevia-conversations-{day}.zip\""
    )) else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    };
    let mut res = Response::new(Body::new(Zip {
        rest: match zip.into_inner() {
            SpooledData::InMemory(bytes) => Rest::Memory(bytes.into_inner().into()),
            SpooledData::OnDisk(file) => Rest::File(tokio::fs::File::from_std(file)),
        },
        left: len,
        _place: place,
    }));
    res.extensions_mut().insert(crate::serve::Download);
    let h = res.headers_mut();
    reply::security_headers(h, true);
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(header::CONTENT_DISPOSITION, disposition);
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// A refusal the page has its own words for.
fn refused(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    let body = serde_json::json!({ "error": message, "code": code });
    let mut res = reply::json(status, &body, true);
    if status != StatusCode::INSUFFICIENT_STORAGE {
        res.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    }
    res
}

fn taken(why: &Taken) -> Response<Body> {
    match why {
        Taken::Own => refused(
            StatusCode::TOO_MANY_REQUESTS,
            "exportRunning",
            "An export of your chats is still running. Wait until it has finished, then try again.",
        ),
        Taken::All => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "exportsBusy",
            "The server is busy with exports of other people. Try again in a few minutes.",
        ),
    }
}

/// One request for the export route; `path` is the WHATWG pathname.
pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    // Node matches the exact pathname and answers other methods with 405 itself.
    if !app.config.rust_export || path != ROUTE || req.method() != Method::GET {
        return app.proxy.forward(conn.peer, req).await;
    }
    let Some(data_dir) = app.config.data_dir.clone() else {
        return identity::Rejection::Unavailable.into_response();
    };
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let authn =
        match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, ROUTE, now)).await {
            Ok(Ok(id)) => id,
            Ok(Err(rejection)) => return rejection.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };
    let user = authn.user.id;
    let place = match app.export.place(&user) {
        Ok(place) => place,
        Err(why) => return taken(&why),
    };
    let Ok(building) = Arc::clone(&app.export.building).acquire_owned().await else {
        return reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true);
    };
    let space = Arc::clone(&app.export.space);
    let worker = Arc::clone(app);
    let done = tokio::task::spawn_blocking(move || {
        // The building alone is over with this closure; the place goes on with the ZIP.
        let _building = building;
        let when = identity::now_ms();
        let done = match export_on(&data_dir, &user, when, Limits::default(), space) {
            Outcome::Zip { zip, len, day } => match audit(&worker, &user, len) {
                Ok(()) => {
                    return Done::Zip {
                        zip,
                        len,
                        day,
                        place,
                    }
                }
                Err(_) => Done::Internal,
            },
            Outcome::TooLarge(message) => Done::TooLarge(message),
            Outcome::NoSpace => Done::NoSpace,
            Outcome::Internal => Done::Internal,
        };
        // Nothing is sent: what the export built is freed (a sent ZIP is trimmed by its body).
        server_export::route::return_memory();
        done
    })
    .await;
    match done {
        Ok(Done::Zip {
            zip,
            len,
            day,
            place,
        }) => download(zip, len, &day, place),
        Ok(Done::NoSpace) => refused(
            StatusCode::INSUFFICIENT_STORAGE,
            "exportNoSpace",
            "The server's drive is almost full, so there is no room for this export. Your chats are unchanged.",
        ),
        Ok(Done::TooLarge(message)) => reply::error(StatusCode::PAYLOAD_TOO_LARGE, &message, true),
        Ok(Done::Internal) | Err(_) => {
            reply::error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error", true)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn one_place_a_user_and_a_few_in_all_free_again_when_dropped() {
        let exports = Exports::new(server_export::disk::space());
        let mut held: Vec<Place> = (0..PLACES)
            .map(|i| exports.place(&format!("u{i}")).unwrap())
            .collect();
        // Their own export is the reason a user hears, also when all places are taken.
        assert_eq!(exports.place("u0").unwrap_err(), Taken::Own);
        assert_eq!(exports.place("new").unwrap_err(), Taken::All);
        held.remove(0);
        let new = exports.place("new").unwrap();
        assert_eq!(exports.place("u0").unwrap_err(), Taken::All);
        drop((held, new));
        assert!(exports.place("u0").is_ok());
        assert!(exports.users.lock().unwrap().is_empty());
    }
}
