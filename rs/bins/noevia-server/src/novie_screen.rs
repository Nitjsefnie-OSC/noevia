//! Watching the screen of Novie's computer from the app (`GET /api/novie-screen/live`, a WebSocket). Watch only;
//! taking over is `novie_hand.rs`, a line of its own behind the same door ([`knock`], [`may_watch`]).
//!
//! The page talks to this server and this server to the computer: VNC inside TLS with one pinned certificate, over
//! the home network. How nothing the page sends can reach the computer is the `screen-view` crate's own story; this
//! file decides who may look, opens the one connection, and ends the view when it is over.
//!
//! - One account, named in the settings, as an administrator, from a browser's own session. A page of ours has to
//!   ask (the `Origin` must be there and be one of the app's configured addresses).
//! - For everybody else the route does not exist: [`knock`] and [`may_watch`] say no and the request goes on to
//!   wherever an unknown address goes, so there is nothing to tell apart.
//! - Asked again while the view is open ([`Settings::recheck`]), an hour at most, three views at most.
//! - Off unless `NOEVIA_NOVIE_SCREEN=1`. On but incomplete, the server refuses to start and names the setting.
//! - The password is read from its file for each sign-in and wiped right after. Log lines carry a fixed word and the
//!   seconds, never an address, a name or anything of the picture.

use crate::{egress, identity, novie_hand, reply, workspace_proxy, App};
use axum::body::Body;
use axum::http::{header, HeaderValue, Request, Response, StatusCode};
use screen_view::pin::Pin;
use screen_view::{Pace, Password, Why};
use server_auth::{Credential, Creds, Role};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::time::timeout;

/// `1` turns it on; unset, empty or `0` is off.
pub const ENABLE_ENV: &str = "NOEVIA_NOVIE_SCREEN";
/// The one account (its id) that may watch.
pub const ACCOUNT_ENV: &str = "NOEVIA_NOVIE_SCREEN_ACCOUNT";
/// The computer: a private address and a port. Never a name.
pub const TARGET_ENV: &str = "NOEVIA_NOVIE_SCREEN_TARGET";
/// SHA-256 of its certificate.
pub const CERT_ENV: &str = "NOEVIA_NOVIE_SCREEN_CERT_SHA256";
/// Absolute path of an owner-only file with the view-only password.
pub const PASSWORD_FILE_ENV: &str = "NOEVIA_NOVIE_SCREEN_PASSWORD_FILE";
/// How often an open view asks whether its person may still watch (milliseconds, default 60000). Tests shorten it.
pub const RECHECK_ENV: &str = "NOEVIA_NOVIE_SCREEN_RECHECK_MS";

/// The port of the hand on that computer (`novie_hand.rs`). Empty: watching only.
pub const HAND_PORT_ENV: &str = "NOEVIA_NOVIE_SCREEN_HAND_PORT";

pub const PATH: &str = "/api/novie-screen/live";
/// The flag in `GET /api/features` that shows the page, for that one account.
pub const FLAG: &str = "workspaceNovieComputer";

const VIEWERS: usize = 3;
const CONNECT: Duration = Duration::from_secs(5);
const SIGN_IN: Duration = Duration::from_secs(10);
const LONGEST: Duration = Duration::from_secs(60 * 60);

/// Everything the operator set.
#[derive(Clone)]
pub struct Settings {
    account: String,
    target: SocketAddr,
    pin: Pin,
    password_file: PathBuf,
    recheck: Duration,
    viewers: Arc<Semaphore>,
    pub(crate) hand: Option<Hand>,
}

/// Where the hand listens. Its certificate is the screen's.
#[derive(Clone)]
pub(crate) struct Hand {
    pub(crate) at: SocketAddr,
    pub(crate) callers: Arc<Semaphore>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("novie_screen::Settings(..)")
    }
}

impl Settings {
    /// `Ok(None)` when off.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Option<Settings>, String> {
        let value = |name: &str| get(name).unwrap_or_default().trim().to_owned();
        match value(ENABLE_ENV).as_str() {
            "" | "0" => return Ok(None),
            "1" => {}
            _ => return Err(format!("{ENABLE_ENV}: expected 0, 1 or empty")),
        }
        let account = value(ACCOUNT_ENV);
        if account.is_empty() {
            return Err(format!("{ACCOUNT_ENV}: the account id that may watch"));
        }
        let target = value(TARGET_ENV)
            .parse::<SocketAddr>()
            .ok()
            .filter(|a| at_home(a.ip()) && a.port() != 0)
            .ok_or_else(|| format!("{TARGET_ENV}: want <private address>:<port>, no name"))?;
        let pin = Pin::parse(&value(CERT_ENV))
            .ok_or_else(|| format!("{CERT_ENV}: want the certificate's SHA-256, 64 hex digits"))?;
        let password_file = PathBuf::from(value(PASSWORD_FILE_ENV));
        // Read once now, so that a missing or readable-by-all file shows at the start and not on his phone.
        password(&password_file).map_err(|why| format!("{PASSWORD_FILE_ENV}: {why}"))?;
        let recheck = match value(RECHECK_ENV).as_str() {
            "" => Duration::from_secs(60),
            v => match v.parse::<u64>() {
                Ok(ms) if (10..=60_000).contains(&ms) => Duration::from_millis(ms),
                _ => return Err(format!("{RECHECK_ENV}: want 10 to 60000 milliseconds")),
            },
        };
        let hand = match value(HAND_PORT_ENV).as_str() {
            "" => None,
            v => match v.parse::<u16>() {
                Ok(port) if port != 0 && port != target.port() => Some(Hand {
                    at: SocketAddr::new(target.ip(), port),
                    callers: Arc::new(Semaphore::new(VIEWERS)),
                }),
                _ => {
                    return Err(format!(
                        "{HAND_PORT_ENV}: want a port, not the screen's own"
                    ))
                }
            },
        };
        Ok(Some(Settings {
            hand,
            account,
            target,
            pin,
            password_file,
            recheck,
            viewers: Arc::new(Semaphore::new(VIEWERS)),
        }))
    }

    /// Whether this is the one account.
    pub fn is_for(&self, account: &str) -> bool {
        self.account == account
    }

    /// Whether the computer can also be taken over.
    pub fn has_hand(&self) -> bool {
        self.hand.is_some()
    }

    /// A line to this port of the computer, which has shown the one certificate.
    pub(crate) async fn reach(&self, at: SocketAddr) -> Result<Inside, Why> {
        let tcp = timeout(CONNECT, egress::tcp_connect_checked(at)).await;
        let tcp = tcp.ok().and_then(Result::ok).ok_or(Why::Unreachable)?;
        let _ = tcp.set_nodelay(true);
        let tls = timeout(CONNECT, screen_view::pinned(tcp, at.ip(), self.pin)).await;
        tls.unwrap_or(Err(Why::Unreachable))
    }

    /// Ends when this person may no longer be here, or after the longest time.
    pub(crate) async fn until_over(&self, app: &Arc<App>, creds: &Creds) {
        let watching = async {
            loop {
                tokio::time::sleep(self.recheck).await;
                if !may_watch(app, creds).await {
                    return;
                }
            }
        };
        let _ = timeout(LONGEST, watching).await;
    }
}

fn at_home(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback(),
    }
}

/// The password from its file: a plain file, its owner's only, eight printable characters and maybe a newline.
fn password(path: &Path) -> Result<Password, &'static str> {
    use std::io::Read;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const UNREADABLE: &str = "cannot read the file";
    if !path.is_absolute() {
        return Err("must be an absolute path");
    }
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
        .map_err(|_| UNREADABLE)?;
    let meta = file.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
        return Err("must be a plain file only its owner can read (0400)");
    }
    // Room for a little more than is allowed, so that too much is noticed.
    let mut raw = zeroize::Zeroizing::new(Vec::with_capacity(64));
    file.take(64)
        .read_to_end(&mut raw)
        .map_err(|_| UNREADABLE)?;
    Password::new(raw.trim_ascii_end()).ok_or("must hold the eight characters of the password")
}

/// Which of the two lines somebody asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// To watch: this file.
    Watch,
    /// To take over: `novie_hand.rs`.
    Hand,
}

/// The part that needs only the request: is this somebody asking for her computer? `None` for everything else.
pub fn knock(app: &App, req: &Request<Body>) -> Option<(Asks, Creds)> {
    let settings = app.config.novie_screen.as_ref()?;
    let asks = match req.uri().path() {
        PATH => Asks::Watch,
        novie_hand::PATH if settings.has_hand() => Asks::Hand,
        _ => return None,
    };
    workspace_proxy::is_ws_handshake(req.method(), req.headers()).then(|| {
        let headers = req.headers().iter();
        let creds = Creds::from_headers(
            req.method().as_str(),
            headers.map(|(k, v)| (k.as_str(), v.as_bytes())),
        );
        (asks, creds)
    })
}

/// Whether the person behind these credentials may watch, now. Anything unclear is a no.
pub async fn may_watch(app: &Arc<App>, creds: &Creds) -> bool {
    let Some(settings) = app.config.novie_screen.as_ref() else {
        return false;
    };
    let (layer, creds, now) = (Arc::clone(&app.identity), creds.clone(), identity::now_ms());
    let asked = tokio::task::spawn_blocking(move || layer.gate_own_page_blocking(&creds, now));
    matches!(asked.await, Ok(Ok(who))
        if settings.is_for(&who.user.id)
            && who.user.role == Role::Admin
            && who.account_role == Role::Admin
            && matches!(who.credential, Credential::Session { .. }))
}

/// Opens the line. The caller has asked [`knock`] and [`may_watch`].
pub fn serve(app: &Arc<App>, asks: Asks, creds: Creds, mut req: Request<Body>) -> Response<Body> {
    let key = req.headers().get(header::SEC_WEBSOCKET_KEY);
    let accept = key.map(|k| screen_view::accept_key(k.as_bytes()));
    let Some(Ok(accept)) = accept.map(HeaderValue::try_from) else {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    };
    let page = hyper::upgrade::on(&mut req);
    let app = Arc::clone(app);
    egress::spawn_in_context(async move {
        let Ok(page) = page.await else { return };
        let page = screen_view::page_socket(hyper_util::rt::TokioIo::new(page)).await;
        let since = Instant::now();
        let name = match asks {
            Asks::Watch => "novie-screen",
            Asks::Hand => "novie-hand",
        };
        eprintln!("[{name}] opened");
        let word = match asks {
            Asks::Watch => watch(&app, &creds, page).await.word(),
            Asks::Hand => novie_hand::carry(&app, &creds, page).await,
        };
        let seconds = since.elapsed().as_secs();
        eprintln!("[{name}] closed reason={word} seconds={seconds}");
    });
    let mut out = Response::new(Body::empty());
    *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let h = out.headers_mut();
    h.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out
}

pub(crate) type Page = screen_view::PageSocket<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>;

async fn watch(app: &Arc<App>, creds: &Creds, page: Page) -> Why {
    let Some(settings) = app.config.novie_screen.as_ref() else {
        return Why::Ended;
    };
    let Ok(_place) = Arc::clone(&settings.viewers).try_acquire_owned() else {
        screen_view::turn_away(page, Why::TooMany).await;
        return Why::TooMany;
    };
    let screen = match timeout(SIGN_IN, sign_in(settings)).await {
        Ok(Ok(screen)) => screen,
        Ok(Err(why)) => {
            screen_view::turn_away(page, why).await;
            return why;
        }
        Err(_) => {
            screen_view::turn_away(page, Why::Unreachable).await;
            return Why::Unreachable;
        }
    };
    let until_over = async {
        settings.until_over(app, creds).await;
        Why::Ended
    };
    screen_view::show(screen, page, Pace::default(), until_over).await
}

pub(crate) type Inside = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

async fn sign_in(settings: &Settings) -> Result<screen_view::Screen<Inside>, Why> {
    let tcp = timeout(CONNECT, egress::tcp_connect_checked(settings.target))
        .await
        .map_err(|_| Why::Unreachable)?
        .map_err(|_| Why::Unreachable)?;
    let _ = tcp.set_nodelay(true);
    let file = settings.password_file.clone();
    let password = tokio::task::spawn_blocking(move || password(&file))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(Why::Refused)?;
    screen_view::sign_in(tcp, settings.target.ip(), settings.pin, password).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    fn file(dir: &Path, name: &str, text: &str, mode: u32) -> String {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p.display().to_string()
    }

    #[test]
    fn off_by_default_and_complete_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let good: HashMap<&str, String> = HashMap::from([
            (ENABLE_ENV, "1".into()),
            (ACCOUNT_ENV, "account-1".into()),
            (TARGET_ENV, "127.0.0.1:5901".into()),
            (CERT_ENV, "ab".repeat(32)),
            (
                PASSWORD_FILE_ENV,
                file(dir.path(), "ok", "abcdEF12\n", 0o400),
            ),
        ]);
        let read = |env: &HashMap<&str, String>| Settings::read(|k| env.get(k).cloned());
        let s = read(&good).unwrap().unwrap();
        assert!(s.is_for("account-1") && !s.is_for("account-2") && !s.is_for(""));
        assert_eq!(format!("{s:?}"), "novie_screen::Settings(..)");
        assert!(!s.has_hand());
        let mut env = good.clone();
        env.insert(HAND_PORT_ENV, "5902".into());
        let hand = read(&env).unwrap().unwrap().hand.unwrap();
        assert_eq!(hand.at.to_string(), "127.0.0.1:5902");

        for off in ["", "0", " "] {
            let mut env = good.clone();
            env.insert(ENABLE_ENV, off.into());
            assert!(read(&env).unwrap().is_none());
        }
        assert!(read(&HashMap::new()).unwrap().is_none());

        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("ok"), &link).unwrap();
        let bad = [
            (ENABLE_ENV, "true".to_owned()),
            (ACCOUNT_ENV, String::new()),
            (TARGET_ENV, String::new()),
            (TARGET_ENV, "localhost:5901".into()),
            (TARGET_ENV, "127.0.0.1".into()),
            (TARGET_ENV, "127.0.0.1:0".into()),
            (TARGET_ENV, "1.1.1.1:5901".into()),
            (TARGET_ENV, "169.254.169.254:80".into()), // host-hygiene: allow link-local-ula -- refusal test vector
            (CERT_ENV, String::new()),
            (CERT_ENV, "ab".repeat(31)),
            (PASSWORD_FILE_ENV, String::new()),
            (PASSWORD_FILE_ENV, "relative".into()),
            (
                PASSWORD_FILE_ENV,
                dir.path().join("missing").display().to_string(),
            ),
            (PASSWORD_FILE_ENV, dir.path().display().to_string()),
            (PASSWORD_FILE_ENV, link.display().to_string()),
            (
                PASSWORD_FILE_ENV,
                file(dir.path(), "open", "SECRET12", 0o440),
            ),
            (
                PASSWORD_FILE_ENV,
                file(dir.path(), "short", "SECRET1", 0o400),
            ),
            (
                PASSWORD_FILE_ENV,
                file(dir.path(), "long", "SECRET123", 0o400),
            ),
            (RECHECK_ENV, "60001".into()),
            (RECHECK_ENV, "soon".into()),
            (HAND_PORT_ENV, "0".into()),
            (HAND_PORT_ENV, "5901".into()), // the screen itself
            (HAND_PORT_ENV, "127.0.0.1:5902".into()),
            (HAND_PORT_ENV, "70000".into()),
        ];
        for (name, value) in bad {
            let mut env = good.clone();
            env.insert(name, value.clone());
            let why = read(&env).unwrap_err();
            assert!(
                why.starts_with(&format!("{name}:")),
                "{name}={value}: {why}"
            );
            assert!(!why.contains("SECRET"), "{why}");
        }
    }
}
