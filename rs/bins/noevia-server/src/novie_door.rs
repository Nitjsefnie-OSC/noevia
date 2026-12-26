//! Novie's door into Noevia, step 1: reading (off unless `NOEVIA_NOVIE_DOOR=1`; docs/novie-door-into-noevia.md).
//!
//! With one command on her own machine she reads the projects of one account. There are two sides:
//!
//! - **Her side** is a listener of its own: TLS with its own certificate, one address it listens on, one address it
//!   answers. It knows [`pieces::PREFIX`] and nothing else, and the public listener doesn't know that. Every request
//!   needs the `workspace:novie` token of that account ([`key`]) *and* a signature by the key on her machine ([`sign`]), each number
//!   once. It only reads: there is no other method, and nothing here writes a project, a chat or a document.
//! - **His side** ([`knock`], [`who`], [`serve`]) is on the public listener, in his signed-in browser: the switch, and
//!   what she did last. For everybody else the address doesn't exist, as with the Agents tab (novie_tab.rs).
//!
//! The switch is off until he turns it on. Off holds from the moment it is pressed, also when the file can't be written:
//! what is under way sends nothing more, every open connection ends, and whoever asks from then on gets the one word
//! "off". Nothing of hers can delay it: the switch is in memory, with locks of its own. The answer to him waits up to two seconds until the connections are gone; what is left then is ended by force.
//!
//! Chats that used the Diary: only while his Diary switch for her is on, and reading one is a Diary read (the bridge's
//! `note_chat_read`: her model key gets the lock, the log gets a line) before a byte of it leaves.
//!
//! A key of hers with the Diary lock. The front gate refuses such a key everywhere (`legacy_proxy.rs`, deny by default);
//! this list is the one exception. It stands here and not in the gate's list: this listener never passes the gate, so
//! the gate gets no wider by it. The reason it may be: the list only reads this account's stored projects and answers
//! her machine over the private line. It makes no outbound request, and should anything in it ever try, its
//! [`EgressContext`] is nobody's, which the exit refuses while anything of the account is locked.
//!
//! The log is the time, one word for what it was, the project's id and one word for how it went.

pub mod key;
pub mod pieces;
pub mod sign;

use crate::egress::{CredentialScope, EgressContext};
use crate::hermes_diary_bridge::{self as bridge, LineageHeader};
use crate::{egress, identity, reply, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use bytes::Bytes;
use ed25519_dalek::VerifyingKey;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use pieces::Ask;
use serde_json::{json, Value};
use server_auth::service::{self, Scope, ServiceTokenDenied};
use server_auth::{Credential, Creds, Role};
use server_projects::door_files::{self, Numbers, Row};
use server_projects::door_read::No;
use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};
use tokio::task::AbortHandle;
use tokio_rustls::rustls;

/// `1` turns it on; unset, empty or `0` is off.
pub const ENABLE_ENV: &str = "NOEVIA_NOVIE_DOOR";
/// The one account (its id) whose projects she reads.
pub const ACCOUNT_ENV: &str = "NOEVIA_NOVIE_DOOR_ACCOUNT";
/// `<private address>:<port>` to listen on, or `auto:<port>`: this container's own address.
pub const BIND_ENV: &str = "NOEVIA_NOVIE_DOOR_BIND";
/// The one private address that is answered.
pub const CLIENT_ENV: &str = "NOEVIA_NOVIE_DOOR_CLIENT";
/// Absolute paths of the certificate and its key (PEM).
pub const CERT_FILE_ENV: &str = "NOEVIA_NOVIE_DOOR_CERT_FILE";
pub const KEY_FILE_ENV: &str = "NOEVIA_NOVIE_DOOR_KEY_FILE";
/// Absolute path of the public half of her signing key (PEM).
pub const HER_KEY_FILE_ENV: &str = "NOEVIA_NOVIE_DOOR_HER_KEY_FILE";

/// His side.
pub const PAGE: &str = "/api/novie-door";
const PAGE_LAST: &str = "/api/novie-door/last";

const REQUESTS_A_MINUTE: usize = 120;
/// Requests without a good key, signature and time, before anything of them is looked at.
const BAD_A_MINUTE: usize = 30;
/// Everything that knocks, whatever becomes of it: a loop that asks again and again costs his app next to nothing.
const KNOCKS_A_MINUTE: usize = 300;
/// How many read his projects at the same time, and how long another one waits for its turn. Reading a long chat takes
/// memory and a while, and every page of it reads it again.
const READING: u32 = 2;
const TURN: Duration = Duration::from_secs(5);
/// The same for a long one, which waits until nobody reads.
const ALONE: Duration = Duration::from_secs(15);
const CONNECTIONS: usize = 8;
const MINUTE: Duration = Duration::from_secs(60);
const HANDSHAKE: Duration = Duration::from_secs(10);
/// A connection with nothing to say ends after this.
const QUIET: Duration = Duration::from_secs(15);
const LONGEST_CONNECTION: Duration = Duration::from_secs(600);
/// How long the answer to "off" waits for the last connection.
const CLOSING: Duration = Duration::from_secs(2);
/// And after that for what was ended by force.
const FORCED: Duration = Duration::from_millis(200);
/// Nothing here takes a body. One this long is read, so that a changed one is a wrong signature.
const BODY: usize = 64 * 1024;

/// His switch as it is now. The file is read once, at the start, and only written afterwards.
struct Switch {
    on: bool,
    /// What the file says; `None`: nobody knows.
    stored: Option<bool>,
    changed: Option<i64>,
    /// Counts his presses. Only the last one may write, and only it may open.
    press: u64,
}

struct Live {
    /// Every connection ends when this changes.
    cut: watch::Sender<u64>,
    /// Held for moments only, never while anything is read or written: nothing delays an "off".
    switch: Mutex<Switch>,
    /// The switch's file is written by one press at a time. Nothing of hers ever takes this.
    storing: Mutex<()>,
    /// The numbers used and the log: her requests' own files, one at a time.
    files: Mutex<Numbers>,
    reading: Arc<Semaphore>,
    knocks: Mutex<VecDeque<Instant>>,
    asked: Mutex<VecDeque<Instant>>,
    bad: Mutex<VecDeque<Instant>>,
    /// The last refusal of `off` or `slow` in the log: one row a minute is enough of those.
    refused: Mutex<Option<Instant>>,
    connections: Arc<Semaphore>,
    open: Mutex<Connections>,
}

/// The connections there are, by number, each with what ends it by force.
#[derive(Default)]
struct Connections {
    there: BTreeMap<u64, Option<AbortHandle>>,
    next: u64,
}

/// One connection, from before its first byte until its socket is closed.
struct Open {
    live: Arc<Live>,
    number: u64,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Ok(mut open) = self.live.open.lock() {
            open.there.remove(&self.number);
        }
    }
}

impl Live {
    /// `stored`: what the switch's file says and since when, or that it can't be read. Then she stays out, and he is
    /// told that nothing is saved.
    fn new(stored: Option<(bool, Option<i64>)>) -> Live {
        Live {
            cut: watch::channel(0).0,
            switch: Mutex::new(Switch {
                on: stored.is_some_and(|(on, _)| on),
                stored: stored.map(|(on, _)| on),
                changed: stored.and_then(|(_, since)| since),
                press: 0,
            }),
            storing: Mutex::new(()),
            files: Mutex::default(),
            reading: Arc::new(Semaphore::new(READING as usize)),
            knocks: Mutex::default(),
            asked: Mutex::default(),
            bad: Mutex::default(),
            refused: Mutex::default(),
            connections: Arc::new(Semaphore::new(CONNECTIONS)),
            open: Mutex::default(),
        }
    }

    fn switch(&self) -> MutexGuard<'_, Switch> {
        // Whoever panicked with it: an "off" must get through.
        self.switch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn on(&self) -> bool {
        self.switch().on
    }

    /// His press, in the moment it comes. An "off" holds from here on; an "on" not before it is stored.
    fn press(&self, on: bool) -> u64 {
        let mut switch = self.switch();
        if !on {
            switch.on = false;
        }
        switch.press += 1;
        switch.press
    }

    /// Stores press number `press`, unless a later one came: that one decides. Blocking. Whether there is nothing left
    /// to say about it: stored, or overtaken.
    fn store(&self, dir: &Path, press: u64, on: bool, now_s: i64) -> bool {
        let _one = self.storing.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let mut switch = self.switch();
            if switch.press != press {
                return true;
            }
            // A page that only says again what is stored changes no date.
            if switch.stored == Some(on) {
                switch.on = on;
                return true;
            }
        }
        let stored = door_files::set_switch(dir, on, now_s).is_ok();
        let mut switch = self.switch();
        if stored {
            switch.stored = Some(on);
            switch.changed = Some(now_s);
            // An "off" that came while this was written has the last word, and writes next.
            if switch.press == press {
                switch.on = on;
            }
        }
        stored
    }

    /// For a new connection: the sign to end, then its number. In this order: what has a number hears the sign.
    fn join(self: &Arc<Self>) -> Option<(watch::Receiver<u64>, Open)> {
        let cut = self.cut.subscribe();
        let mut open = self.open.lock().ok()?;
        let number = open.next;
        open.next += 1;
        open.there.insert(number, None);
        let live = Arc::clone(self);
        Some((cut, Open { live, number }))
    }

    /// How connection `number` can be ended by force. It may have ended by itself already.
    fn can_be_ended(&self, number: u64, how: AbortHandle) {
        if let Ok(mut open) = self.open.lock() {
            if let Some(it) = open.there.get_mut(&number) {
                *it = Some(how);
            }
        }
    }

    /// Tells every connection to end. A connection that hears it sends nothing more: what it was doing is dropped where
    /// it stands. The first number that isn't meant: those that come from here on.
    fn end_all(&self) -> Option<u64> {
        let until = self.open.lock().ok().map(|open| open.next);
        self.cut.send_modify(|n| *n = n.wrapping_add(1));
        until
    }

    /// Waits up to [`CLOSING`] for the ones told to end, then ends what is left by force. Whether they are really gone.
    async fn all_gone(&self, until: Option<u64>) -> bool {
        let Some(until) = until else { return false };
        if self.wait(until, CLOSING).await {
            return true;
        }
        let left: Vec<AbortHandle> = self.open.lock().map_or(Vec::new(), |open| {
            let left = open.there.range(..until);
            left.filter_map(|(_, how)| how.clone()).collect()
        });
        println!("{}", forced(left.len()));
        for how in &left {
            how.abort();
        }
        self.wait(until, FORCED).await
    }

    async fn wait(&self, until: u64, most: Duration) -> bool {
        let gone = || {
            self.open
                .lock()
                .is_ok_and(|open| open.there.range(..until).next().is_none())
        };
        let gone = async {
            while !gone() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(most, gone).await.is_ok()
    }
}

/// The line for the server's log. It gets a number and can say nothing else.
fn forced(connections: usize) -> String {
    format!("[novie-door] off: {connections} ended by force")
}

/// For the end-to-end tests only.
#[doc(hidden)]
pub mod testing {
    use super::{App, Live};
    use std::sync::Arc;

    /// Takes so many of the two places for reading, until what comes back is dropped.
    pub fn hold_reading(app: &App, places: u32) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let live = &app.config.novie_door.as_ref()?.live;
        Arc::clone(&live.reading)
            .try_acquire_many_owned(places)
            .ok()
    }

    /// Her files are busy for so long: a slow disk under a request of hers.
    pub fn busy_files(app: &App, how_long: std::time::Duration) {
        if let Some(settings) = app.config.novie_door.as_ref() {
            let live = Arc::clone(&settings.live);
            let (held, is_held) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _files = live.files.lock();
                let _ = held.send(());
                std::thread::sleep(how_long);
            });
            let _ = is_held.recv();
        }
    }

    /// Off without telling the connections, to see what a request under way does by itself.
    pub fn off_without_a_cut(app: &App) {
        if let Some(settings) = app.config.novie_door.as_ref() {
            settings.live.press(false);
        }
    }

    /// A connection that never listens to the sign to end. The task answers when it is ended by force.
    pub fn stubborn(app: &App) -> Option<tokio::task::JoinHandle<()>> {
        let live: Arc<Live> = Arc::clone(&app.config.novie_door.as_ref()?.live);
        let (_, open) = live.join()?;
        let number = open.number;
        let task = tokio::spawn(async move {
            let _open = open;
            std::future::pending::<()>().await;
        });
        live.can_be_ended(number, task.abort_handle());
        Some(task)
    }
}

/// Everything the operator set.
#[derive(Clone)]
pub struct Settings {
    account: String,
    bind: SocketAddr,
    client: IpAddr,
    tls: Arc<rustls::ServerConfig>,
    her_key: VerifyingKey,
    live: Arc<Live>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("novie_door::Settings(..)")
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
        if account.len() != 36
            || server_projects::store::user_dir(Path::new("/"), &account).is_err()
        {
            return Err(format!("{ACCOUNT_ENV}: want the id of the one account"));
        }
        let bind = bind_of(&value(BIND_ENV))?;
        let client = value(CLIENT_ENV)
            .parse::<IpAddr>()
            .ok()
            .filter(at_home)
            .ok_or_else(|| {
                format!("{CLIENT_ENV}: want the one private address of her machine, no name and no range")
            })?;
        let file = |name: &str, forbidden: u32| {
            text_of(Path::new(&value(name)), forbidden).map_err(|why| format!("{name}: {why}"))
        };
        let (cert, key) = (file(CERT_FILE_ENV, 0o022)?, file(KEY_FILE_ENV, 0o077)?);
        let her_key = sign::public_half(&file(HER_KEY_FILE_ENV, 0o022)?).ok_or_else(|| {
            format!("{HER_KEY_FILE_ENV}: want one Ed25519 public key (-----BEGIN PUBLIC KEY-----)")
        })?;
        let data = get("UI_DATA_DIR").filter(|d| !d.is_empty());
        let stored = match data.map(|d| server_projects::store::user_dir(Path::new(&d), &account)) {
            Some(Ok(dir)) => door_files::switch(&dir).ok(),
            _ => Some((false, None)),
        };
        if stored.is_none() {
            eprintln!("[novie-door] the switch's file can't be read: she stays out until he sets it again");
        }
        Ok(Some(Settings {
            account,
            bind,
            client,
            tls: tls(&cert, &key)?,
            her_key,
            live: Arc::new(Live::new(stored)),
        }))
    }

    pub fn account(&self) -> &str {
        &self.account
    }
}

fn at_home(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
    }
}

fn bind_of(v: &str) -> Result<SocketAddr, String> {
    let want = || format!("{BIND_ENV}: want <private address>:<port> or auto:<port>");
    let at = match v.strip_prefix("auto:") {
        Some(port) => {
            let port: u16 = port.parse().map_err(|_| want())?;
            let own = bridge::resolve_default_route_v4_live(false).map_err(|_| {
                format!("{BIND_ENV}: auto finds no private address of its own here")
            })?;
            SocketAddr::new(IpAddr::V4(own), port)
        }
        None => v.parse().map_err(|_| want())?,
    };
    if at.port() == 0 || !at_home(&at.ip()) {
        return Err(want());
    }
    Ok(at)
}

/// A small plain file that `forbidden` (mode bits) does not open to others.
fn text_of(path: &Path, forbidden: u32) -> Result<zeroize::Zeroizing<String>, &'static str> {
    use std::io::Read;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const UNREADABLE: &str = "cannot read the file";
    if !path.is_absolute() {
        return Err("want an absolute path");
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
            "must be a plain file that others can't change (and the key: can't read; mode 0400)",
        );
    }
    let mut text = zeroize::Zeroizing::new(String::new());
    file.take(64 * 1024)
        .read_to_string(&mut text)
        .map_err(|_| UNREADABLE)?;
    Ok(text)
}

fn tls(cert: &str, key: &str) -> Result<Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    let bad_cert =
        || format!("{CERT_FILE_ENV}: want one certificate (-----BEGIN CERTIFICATE-----)");
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|_| bad_cert())?;
    if certs.len() != 1 {
        return Err(bad_cert());
    }
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes())
        .map_err(|_| format!("{KEY_FILE_ENV}: want a private key (-----BEGIN PRIVATE KEY-----)"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| "Novie's door: no TLS versions".to_owned())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map(Arc::new)
        .map_err(|_| format!("{KEY_FILE_ENV}: this key does not belong to the certificate"))
}

// ── her side ──

/// Listens, when the door is set up. An address that can't be listened on stops the start.
pub async fn start(
    app: &Arc<App>,
    stop: watch::Receiver<bool>,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    let Some(settings) = app.config.novie_door.as_ref() else {
        return Ok(None);
    };
    let listener = TcpListener::bind(settings.bind)
        .await
        .map_err(|e| format!("{BIND_ENV}: cannot listen there: {e}"))?;
    println!("noevia-server: Novie's door is there (his switch decides whether it opens)");
    Ok(Some(tokio::spawn(run(Arc::clone(app), listener, stop))))
}

/// Answers on `listener` until `stop`.
pub async fn run(app: Arc<App>, listener: TcpListener, mut stop: watch::Receiver<bool>) {
    let Some(settings) = app.config.novie_door.clone() else {
        return;
    };
    loop {
        let (stream, peer) = tokio::select! {
            _ = stop.changed() => return,
            next = listener.accept() => match next {
                Ok(it) => it,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            },
        };
        // Another machine gets no byte, not even the certificate.
        if peer.ip().to_canonical() != settings.client {
            continue;
        }
        let Ok(place) = Arc::clone(&settings.live.connections).try_acquire_owned() else {
            continue;
        };
        // Before the first byte is read: an "off" from here on ends this connection.
        let Some((mut cut, open)) = settings.live.join() else {
            continue;
        };
        let (number, live) = (open.number, Arc::clone(&settings.live));
        let (app, settings, mut stop) = (Arc::clone(&app), settings.clone(), stop.clone());
        let task = tokio::spawn(async move {
            // Let go after the socket, which ends with the choice below.
            let (_place, _open) = (place, open);
            tokio::select! {
                _ = cut.changed() => {}
                _ = stop.changed() => {}
                _ = tokio::time::sleep(LONGEST_CONNECTION) => {}
                () = connection(app, settings, stream) => {}
            }
        });
        live.can_be_ended(number, task.abort_handle());
    }
}

async fn connection(app: Arc<App>, settings: Settings, stream: TcpStream) {
    let accept = tokio_rustls::TlsAcceptor::from(Arc::clone(&settings.tls)).accept(stream);
    let Ok(Ok(stream)) = tokio::time::timeout(HANDSHAKE, accept).await else {
        return;
    };
    let service = hyper::service::service_fn(move |req: Request<Incoming>| {
        let (app, settings) = (Arc::clone(&app), settings.clone());
        // Nothing here goes out. Were something to try, it would be nobody's request, which the exit refuses while
        // anything of this account is locked.
        let ctx = EgressContext::for_source_with_scope(
            Arc::clone(&app.egress_source),
            Some(settings.account.clone()),
            CredentialScope::Unbound,
            LineageHeader::Absent,
        );
        async move {
            let res = egress::scope_context(ctx, answer(&app, &settings, req)).await;
            Ok::<_, std::convert::Infallible>(res)
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(QUIET)
        .max_buf_size(32 * 1024)
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

/// Her refusals, as her command knows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    Key,
    Signature,
    Late,
    Twice,
    Off,
    Slow(i64),
    Missing,
    DiaryOff,
    Unavailable,
}

impl Refusal {
    fn word(self) -> &'static str {
        match self {
            Refusal::Key => "key",
            Refusal::Signature => "signature",
            Refusal::Late => "late",
            Refusal::Twice => "twice",
            Refusal::Off => "off",
            Refusal::Slow(_) => "slow",
            Refusal::Missing => "missing",
            Refusal::DiaryOff => "diary_off",
            Refusal::Unavailable => "unavailable",
        }
    }

    fn status(self) -> StatusCode {
        match self {
            Refusal::Key => StatusCode::UNAUTHORIZED,
            Refusal::Missing => StatusCode::NOT_FOUND,
            Refusal::Slow(_) => StatusCode::TOO_MANY_REQUESTS,
            Refusal::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::FORBIDDEN,
        }
    }
}

impl From<No> for Refusal {
    fn from(no: No) -> Refusal {
        match no {
            No::Missing => Refusal::Missing,
            No::DiaryOff => Refusal::DiaryOff,
            No::Unavailable | No::Alone => Refusal::Unavailable,
        }
    }
}

fn send(status: StatusCode, body: &Value) -> Response<Full<Bytes>> {
    let mut res = Response::new(Full::new(Bytes::from(body.to_string())));
    *res.status_mut() = status;
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn answer(
    app: &Arc<App>,
    settings: &Settings,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    match admitted(app, settings, req).await {
        Ok(body) => send(StatusCode::OK, &body),
        Err(no) => {
            let mut body = json!({"error": no.word()});
            if let (Refusal::Slow(until), Some(o)) = (no, body.as_object_mut()) {
                o.insert("until".into(), json!(until));
            }
            send(no.status(), &body)
        }
    }
}

/// A sign that the request went through something on its way here.
fn forwarded(headers: &HeaderMap) -> bool {
    headers.keys().any(|k| {
        let k = k.as_str();
        k.contains("forwarded")
            || k.starts_with("cf-")
            || matches!(k, "via" | "x-real-ip" | "true-client-ip" | "x-client-ip")
    })
}

/// One more in the last minute, if there is room; otherwise when there is again (seconds).
///
/// Whose count it is: the door's, and so hers. Only one address is let in at all, so everything that knocks comes from her
/// machine, whichever program there sent it and whatever key it shows. A count for each key, connection or request header
/// would be one that whoever knocks could start anew. He never comes through here: his page has routes of its own.
///
/// Looking and counting happen under one lock, so a burst can't slip in between. The window slides: each place becomes free
/// a minute after it was taken, nothing empties it at once, and what is refused takes none. If the count can't be read
/// (somebody panicked with the lock), nobody gets in.
fn room(slot: &Mutex<VecDeque<Instant>>, most: usize, take: bool) -> Result<(), i64> {
    room_at(slot, most, take, Instant::now())
}

fn room_at(
    slot: &Mutex<VecDeque<Instant>>,
    most: usize,
    take: bool,
    now: Instant,
) -> Result<(), i64> {
    let Ok(mut asked) = slot.lock() else {
        return Err(now_s() + 60);
    };
    while asked
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= MINUTE)
    {
        asked.pop_front();
    }
    if asked.len() >= most {
        let wait = asked.front().map_or(MINUTE, |t| {
            MINUTE.saturating_sub(now.saturating_duration_since(*t))
        });
        return Err(now_s() + wait.as_secs() as i64 + 1);
    }
    if take {
        asked.push_back(now);
    }
    Ok(())
}

fn now_s() -> i64 {
    identity::now_ms() / 1000
}

/// Everything between the first byte of a request and its answer, in order.
async fn admitted(
    app: &Arc<App>,
    settings: &Settings,
    req: Request<Incoming>,
) -> Result<Value, Refusal> {
    let live = &settings.live;
    room(&live.knocks, KNOCKS_A_MINUTE, true).map_err(Refusal::Slow)?;
    room(&live.bad, BAD_A_MINUTE, false).map_err(Refusal::Slow)?;
    let signed = signed(app, settings, req).await;
    if matches!(
        signed,
        Err(Refusal::Key | Refusal::Signature | Refusal::Late)
    ) {
        let _ = room(&live.bad, BAD_A_MINUTE, true);
    }
    let (parts, number, at, empty) = signed?;
    // Hers, from here on. What is refused anyway costs no write: its number is only kept in memory.
    let ask = Ask::of(parts.uri.path()).filter(|_| parts.method == Method::GET && empty);
    let kind = ask.as_ref().map_or("other", Ask::kind);
    let refused = if live.on() {
        // A number that comes twice counts here, too.
        room(&live.asked, REQUESTS_A_MINUTE, true)
            .err()
            .map(Refusal::Slow)
    } else {
        Some(Refusal::Off)
    };
    let mut done = if let Some(no) = refused {
        with_files(app, settings, move |_, numbers| {
            numbers.refused(&number, at, now_s());
            Some(())
        })
        .await;
        Err((no, None))
    } else {
        let once = with_files(app, settings, move |dir, numbers| {
            numbers.take(dir, &number, at, now_s()).ok()
        });
        match once.await {
            Some(true) => {}
            Some(false) => return Err(Refusal::Twice),
            None => return Err(Refusal::Unavailable),
        }
        match ask {
            Some(ask) => read(app, settings, ask, parts.uri.query()).await,
            None => Err((Refusal::Missing, None)),
        }
    };
    // The word in his list is the word she gets, so an "off" that came while this was read goes first.
    if let Ok((_, project, _)) = &mut done {
        if !live.on() {
            done = Err((Refusal::Off, project.take()));
        }
    }
    let (project, diary, result) = match &mut done {
        Ok((body, project, diary)) => (project.clone(), *diary, pieces::went(kind, body)),
        Err((no, project)) => (project.clone(), *no == Refusal::DiaryOff, no.word()),
    };
    let row = Row {
        at: now_s(),
        kind: kind.to_owned(),
        project,
        diary,
        result: result.to_owned(),
    };
    if worth_a_row(live, &done)
        && with_files(app, settings, {
            let row = row.clone();
            move |dir, _| door_files::note(dir, &row).ok()
        })
        .await
        .is_none()
    {
        return Err(Refusal::Unavailable);
    }
    let (body, ..) = done.map_err(|(no, _)| no)?;
    // He may have turned it off while the row was written: then she gets nothing, and the row says so.
    if !live.on() {
        with_files(app, settings, move |dir, _| {
            door_files::note_was_off(dir, &row).ok()
        })
        .await;
        return Err(Refusal::Off);
    }
    Ok(body)
}

fn worth_a_row<T>(live: &Live, done: &Result<T, (Refusal, Option<String>)>) -> bool {
    if !matches!(done, Err((Refusal::Off | Refusal::Slow(_), _))) {
        return true;
    }
    let Ok(mut last) = live.refused.lock() else {
        return true;
    };
    let quiet = last.is_some_and(|t| t.elapsed() < MINUTE);
    if !quiet {
        *last = Some(Instant::now());
    }
    !quiet
}

/// The way it came, the key, the signature and the time. What comes out was sent by her, just now.
async fn signed(
    app: &Arc<App>,
    settings: &Settings,
    req: Request<Incoming>,
) -> Result<(axum::http::request::Parts, String, i64, bool), Refusal> {
    let (parts, body) = req.into_parts();
    if forwarded(&parts.headers) {
        return Err(Refusal::Key);
    }
    let mut bearers = parts.headers.get_all(header::AUTHORIZATION).iter();
    let token = match (bearers.next(), bearers.next()) {
        (Some(v), None) => v
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| zeroize::Zeroizing::new(t.to_owned())),
        _ => None,
    }
    .ok_or(Refusal::Key)?;
    let (layer, account) = (Arc::clone(app), settings.account.clone());
    let known = tokio::task::spawn_blocking(move || {
        let denied = ServiceTokenDenied::Unavailable;
        let store = layer.identity.store_blocking().map_err(|_| denied)?;
        let writer = layer.writes.writer().map_err(|_| denied)?;
        let scope = Scope::WorkspaceNovie;
        let it =
            service::verify_service_bearer(&store, &writer, &token, scope, identity::now_ms())?;
        Ok(it.user_id == account && it.account_role == Role::Admin && it.scopes == [scope])
    })
    .await
    .unwrap_or(Err(ServiceTokenDenied::Unavailable));
    match known {
        Ok(true) => {}
        Err(ServiceTokenDenied::Unavailable) => return Err(Refusal::Unavailable),
        Ok(false) | Err(_) => return Err(Refusal::Key),
    }
    let body = tokio::time::timeout(QUIET, Limited::new(body, BODY).collect())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(Refusal::Signature)?
        .to_bytes();
    // The address as it was sent. One with a scheme and a host in it isn't what she sends.
    if parts.uri.authority().is_some() {
        return Err(Refusal::Signature);
    }
    let target = parts
        .uri
        .path_and_query()
        .map_or("", axum::http::uri::PathAndQuery::as_str);
    let (number, at) = sign::check(
        &settings.her_key,
        parts.method.as_str(),
        target,
        &body,
        &parts.headers,
        now_s(),
    )
    .map_err(|bad| match bad {
        sign::Bad::Signature => Refusal::Signature,
        sign::Bad::Late => Refusal::Late,
    })?;
    Ok((parts, number, at, body.is_empty()))
}

type Done = Result<(Value, Option<String>, bool), (Refusal, Option<String>)>;

async fn read(app: &Arc<App>, settings: &Settings, ask: Ask, query: Option<&str>) -> Done {
    let user = settings.account.as_str();
    let diary_on = matches!(ask, Ask::Item(..)) && bridge::chats_open(app, user).await;
    let mut read = Err((No::Alone, None));
    // A long one is found out only on the way: then once more, with every place, so that nobody else reads meanwhile.
    for alone in [false, true] {
        let places = if alone { READING } else { 1 };
        let wait = if alone { ALONE } else { TURN };
        let turn = Arc::clone(&settings.live.reading).acquire_many_owned(places);
        let Ok(Ok(place)) = tokio::time::timeout(wait, turn).await else {
            return Err((Refusal::Slow(now_s() + TURN.as_secs() as i64), None));
        };
        read = pieces::read(app, user, ask.clone(), diary_on, alone, place).await;
        if !matches!(read, Err((No::Alone, _))) {
            break;
        }
    }
    let read = read.map_err(|(no, project)| (no.into(), project))?;
    let project = read.project;
    let Some(body) = pieces::page(&read.got.pieces, query) else {
        return Err((Refusal::Missing, project));
    };
    if read.got.diary {
        // The lock and the bridge's line come first. Without them, or with the switch off by now: nothing.
        let bytes = body.to_string().len();
        if bridge::note_chat_read(app, user, settings.client, bytes)
            .await
            .is_err()
        {
            return Err((Refusal::DiaryOff, project));
        }
    }
    Ok((body, project, read.got.diary))
}

/// Runs `f` on her files in the account's folder, one at a time, off the async threads. `None`: it didn't work.
async fn with_files<T: Send + 'static>(
    app: &Arc<App>,
    settings: &Settings,
    f: impl FnOnce(&Path, &mut Numbers) -> Option<T> + Send + 'static,
) -> Option<T> {
    let dir: PathBuf = app.config.data_dir.clone()?;
    let settings = settings.clone();
    tokio::task::spawn_blocking(move || {
        let mut numbers = settings.live.files.lock().ok()?;
        let dir = server_projects::store::user_dir(&dir, &settings.account).ok()?;
        f(&dir, &mut numbers)
    })
    .await
    .ok()
    .flatten()
}

// ── his side ──

/// Whether this is a request for his side. Needs only the request.
pub fn knock(app: &App, req: &Request<Body>) -> Option<Creds> {
    app.config.novie_door.as_ref()?;
    matches!(req.uri().path(), PAGE | PAGE_LAST).then(|| {
        Creds::from_headers(
            req.method().as_str(),
            req.headers()
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_bytes())),
        )
    })
}

/// Whether he is behind these credentials, now: the one account, as an administrator, in a browser's own session, with
/// the origin and CSRF checks every write has. For everybody else the address doesn't exist.
pub async fn is_him(app: &Arc<App>, creds: Creds, path: &str) -> bool {
    let Some(settings) = app.config.novie_door.as_ref() else {
        return false;
    };
    if !matches!(creds.sec_fetch_site.as_deref(), None | Some("same-origin")) {
        return false;
    }
    let (layer, path) = (Arc::clone(&app.identity), path.to_owned());
    let asked =
        tokio::task::spawn_blocking(move || layer.gate_current_blocking(&creds, &path)).await;
    let Ok(Ok(it)) = asked else { return false };
    it.user.id == settings.account
        && it.user.role == Role::Admin
        && it.account_role == Role::Admin
        && matches!(it.credential, Credential::Session { .. })
}

/// Exactly `{"on": true}` or `{"on": false}`.
fn turn(body: &[u8]) -> Option<bool> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let fields = v.as_object().filter(|o| o.len() == 1)?;
    fields.get("on")?.as_bool()
}

/// One request of his. The caller has asked [`knock`] and [`is_him`].
pub async fn serve(app: &Arc<App>, req: Request<Body>) -> Response<Body> {
    let Some(settings) = app.config.novie_door.clone() else {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    };
    let unavailable = || reply::error(StatusCode::SERVICE_UNAVAILABLE, "unavailable", true);
    // Only the answer to an "off" says it.
    let mut connections = None;
    let (parts, body) = req.into_parts();
    match (parts.method.as_str(), parts.uri.path()) {
        ("GET", PAGE) => {}
        ("POST", PAGE) => {
            let sent = axum::body::to_bytes(body, 1024).await.ok();
            let Some(on) = sent.and_then(|b| turn(&b)) else {
                return reply::error(
                    StatusCode::BAD_REQUEST,
                    "want {\"on\": true or false}",
                    true,
                );
            };
            let (stored, closed) = set(app, &settings, on).await;
            connections = closed.map(|yes| if yes { "closed" } else { "closing" });
            if !stored {
                let mut body = json!({"error": "unavailable"});
                say(&mut body, connections);
                return reply::json(StatusCode::SERVICE_UNAVAILABLE, &body, true);
            }
        }
        ("GET", PAGE_LAST) => {
            return match last(app, &settings).await {
                Some(body) => reply::json(StatusCode::OK, &body, true),
                None => unavailable(),
            }
        }
        _ => return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true),
    }
    match state(app, &settings).await {
        Some(mut body) => {
            say(&mut body, connections);
            reply::json(StatusCode::OK, &body, true)
        }
        None => unavailable(),
    }
}

fn say(body: &mut Value, connections: Option<&str>) {
    if let (Some(word), Some(o)) = (connections, body.as_object_mut()) {
        o.insert("connections".into(), json!(word));
    }
}

/// Off holds at once and in any case; on only once it is stored. Whether it is stored, and after an "off" whether the
/// connections are gone; nothing about them when an "on" came in the meantime, because then there may be new ones.
async fn set(app: &Arc<App>, settings: &Settings, on: bool) -> (bool, Option<bool>) {
    let live = Arc::clone(&settings.live);
    let press = live.press(on);
    let told = (!on).then(|| live.end_all());
    let data = app.config.data_dir.clone();
    let (writer, account) = (Arc::clone(&live), settings.account.clone());
    let stored = tokio::task::spawn_blocking(move || {
        data.and_then(|d| server_projects::store::user_dir(&d, &account).ok())
            .is_some_and(|dir| writer.store(&dir, press, on, now_s()))
    });
    let stored = async { stored.await.unwrap_or(false) };
    // Side by side: a slow disk doesn't put off the end by force.
    let gone = async {
        match told {
            Some(until) => Some(live.all_gone(until).await),
            None => None,
        }
    };
    let (stored, closed) = tokio::join!(stored, gone);
    (stored, closed.filter(|_| !live.on()))
}

async fn state(app: &Arc<App>, settings: &Settings) -> Option<Value> {
    let (on, saved, changed) = {
        let switch = settings.live.switch();
        // Not saved: he turned it off and the file says something else, or nobody knows what. Off holds until the next
        // start, and since when isn't stored.
        let saved = switch.stored == Some(switch.on);
        (switch.on, saved, switch.changed.filter(|_| saved))
    };
    let (layer, account) = (Arc::clone(app), settings.account.clone());
    let token = tokio::task::spawn_blocking(move || her_token(&layer, &account))
        .await
        .ok()
        .flatten()?;
    let diary = bridge::chats_open(app, &settings.account).await;
    Some(json!({"on": on, "saved": saved, "changedAt": changed, "token": token, "diary": diary}))
}

/// Her live token for this door, without the token itself. `None`: it can't be told.
fn her_token(app: &App, account: &str) -> Option<Value> {
    let store = app.identity.store_blocking().ok()?;
    let sql = format!(
        "SELECT device_grants.id, device_grants.client_name, device_grants.last_used_at FROM device_grants
         WHERE device_grants.user_id=?1 AND device_grants.expires_at>?2 AND {} ORDER BY device_grants.last_used_at DESC",
        service::REAL_GRANT_SQL
    );
    let rows: Vec<(String, String, i64)> = store
        .read(|r| {
            r.rows(&sql, (account, identity::now_ms()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
        })
        .ok()?;
    let hers = rows.into_iter().find_map(|(id, name, used)| {
        let name = service::parse_client_name(&name)?;
        (name.scopes == [Scope::WorkspaceNovie])
            .then(|| json!({"id": id, "label": name.label, "lastUsedAt": used / 1000}))
    });
    Some(hers.unwrap_or(Value::Null))
}

async fn last(app: &Arc<App>, settings: &Settings) -> Option<Value> {
    let rows = with_files(app, settings, |dir, _| door_files::last(dir).ok()).await?;
    let names = pieces::names(app, &settings.account).await.ok()?;
    let entries: Vec<Value> = rows
        .into_iter()
        .map(|(row, times)| {
            let project = row.project.map(|id| {
                let name = names.iter().find(|(i, _)| *i == id).map(|(_, n)| n);
                json!({"id": id, "name": name})
            });
            json!({"at": row.at, "kind": row.kind, "project": project, "diary": row.diary, "result": row.result, "times": times})
        })
        .collect();
    Some(json!({"entries": entries}))
}

#[cfg(test)]
mod tests;
