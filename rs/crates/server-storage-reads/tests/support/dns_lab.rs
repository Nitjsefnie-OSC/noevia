#[allow(dead_code)]
#[path = "tls_fixture.rs"]
pub mod pki;
use server_storage_reads::{
    admission::Admission,
    isolated::{self, NetworkObservation},
    protocol::{Method, Request},
    response_ipc::Reply,
    TEXT_BYTES,
};
use std::{
    net::{SocketAddr, TcpListener},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{timeout_at, Instant},
};
use zeroize::Zeroizing;
#[derive(Default)]
pub struct Report {
    pub tcp: bool,
    pub tls: bool,
    pub sni: bool,
    pub input: Vec<u8>,
}
/// A loopback listener whose port is also held, bound but never listening, on the other address
/// family. noevia-rs#900: the kernel hands out IPv4 and IPv6 loopback ports independently, so the
/// same port number can be another test's server on the other family. A resolver answer that
/// tries the other family first (v4-v6, v6-v4) then reached that server (a TLS failure here, a
/// stray connection there) instead of being refused. A held port is always refused.
pub struct Bound {
    pub listener: TcpListener,
    _other: rustix::fd::OwnedFd,
}
fn loopback(v6: bool, port: u16) -> SocketAddr {
    if v6 {
        SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port))
    } else {
        SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port))
    }
}
fn bind(v6: bool, port: u16) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind(loopback(v6, port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}
/// Ports already taken on the other family are skipped. A machine full of other tests' connections can be out of ports
/// for a moment, so this goes on until one comes free; twenty seconds without one means no loopback.
const PORT_WAIT: Duration = Duration::from_secs(20);
/// A listener on any port of one family; `None`, after a moment, while the machine has none left.
fn free(v6: bool) -> Option<TcpListener> {
    match bind(v6, 0) {
        Ok(listener) => Some(listener),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            std::thread::sleep(Duration::from_millis(1));
            None
        }
        Err(_) => panic!("CONTROL IPv6/IPv4 loopback required"),
    }
}
pub fn listener(v6: bool) -> Bound {
    let start = std::time::Instant::now();
    while start.elapsed() < PORT_WAIT {
        let Some(listener) = free(v6) else {
            continue;
        };
        let port = listener
            .local_addr()
            .unwrap_or_else(|_| unreachable!())
            .port();
        let family = if v6 {
            rustix::net::AddressFamily::INET
        } else {
            rustix::net::AddressFamily::INET6
        };
        let other = rustix::net::socket(family, rustix::net::SocketType::STREAM, None)
            .unwrap_or_else(|_| panic!("CONTROL IPv6/IPv4 loopback required"));
        match rustix::net::bind(&other, &loopback(!v6, port)) {
            Ok(()) => {
                return Bound {
                    listener,
                    _other: other,
                }
            }
            Err(rustix::io::Errno::ADDRINUSE) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => panic!("CONTROL IPv6/IPv4 loopback required"),
        }
    }
    panic!("CONTROL no loopback port free on both families")
}
/// An IPv4 and an IPv6 listener on one port.
pub fn pair() -> (TcpListener, TcpListener) {
    let start = std::time::Instant::now();
    while start.elapsed() < PORT_WAIT {
        let Some(v4) = free(false) else {
            continue;
        };
        let port = v4.local_addr().unwrap_or_else(|_| unreachable!()).port();
        match bind(true, port) {
            Ok(v6) => return (v4, v6),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => panic!("CONTROL IPv6 loopback required"),
        }
    }
    panic!("CONTROL no loopback port free on both families")
}
pub async fn serve(
    listener: TcpListener,
    config: Arc<rustls::ServerConfig>,
    byte: u8,
    body_delay: Duration,
) -> Report {
    let mut report = Report::default();
    let deadline = Instant::now() + Duration::from_secs(2);
    let listener = tokio::net::TcpListener::from_std(listener).unwrap_or_else(|_| unreachable!());
    let socket = match timeout_at(deadline, listener.accept()).await {
        Ok(Ok((socket, _))) => socket,
        _ => return report,
    };
    report.tcp = true;
    let mut stream = match timeout_at(
        deadline,
        tokio_rustls::TlsAcceptor::from(config).accept(socket),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        _ => return report,
    };
    report.tls = true;
    report.sni = stream.get_ref().1.server_name() == Some("localhost");
    let mut scratch = [0; 4096];
    while !report.input.windows(4).any(|b| b == b"\r\n\r\n") {
        match timeout_at(deadline, stream.read(&mut scratch)).await {
            Ok(Ok(0)) => return report,
            Ok(Ok(n)) => {
                assert!(report.input.len() + n <= 65536, "CONTROL input bound");
                report
                    .input
                    .extend_from_slice(scratch.get(..n).unwrap_or_else(|| unreachable!()));
            }
            _ => return report,
        }
    }
    tokio::time::sleep(body_delay).await;
    let mut message = b"HTTP/1.1 200 Fixed\r\nContent-Length: 1\r\n\r\n".to_vec();
    message.push(byte);
    let _ = timeout_at(deadline, stream.write_all(&message)).await;
    let _ = timeout_at(deadline, stream.shutdown()).await;
    report
}
pub fn request(host: &str, port: u16, timeout: Duration) -> Request {
    Request {
        method: Method::Propfind,
        url: format!("https://{host}:{port}/signed%2Fpath?X=a%2Fb"),
        headers: vec![(
            "host".into(),
            Zeroizing::new("different.synthetic.invalid".into()),
        )],
        body_cap: TEXT_BYTES,
        body: Default::default(),
        attempt_timeout: timeout,
    }
}
pub fn command(fixture: &pki::Fixture, mode: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_private-dns-fixture"));
    command.arg(mode).arg(&fixture.directory);
    command
        .env("LOCALDOMAIN", "synthetic.invalid")
        .env("RES_OPTIONS", "attempts:9");
    command
}
#[allow(clippy::too_many_arguments)]
pub fn run(
    fixture: &pki::Fixture,
    mode: &str,
    host: &str,
    bound: Bound,
    dns_cert: bool,
    timeout: Duration,
    delay: Duration,
    child_deadline_only: bool,
    check: impl FnOnce(&Reply<'_>),
) -> Report {
    // The other family's port stays held until the child is reaped and the server has returned.
    let Bound {
        listener,
        _other: _held,
    } = bound;
    let port = listener
        .local_addr()
        .unwrap_or_else(|_| unreachable!())
        .port();
    let config = fixture.server(dns_cert).unwrap_or_else(|_| unreachable!());
    std::thread::scope(|scope| {
        let server = scope.spawn(move || {
            server_storage_reads::child_http::runtime()
                .unwrap_or_else(|_| unreachable!())
                .block_on(serve(listener, config, b'x', delay))
        });
        let admission = Admission::default();
        let permit = admission
            .try_acquire("dns")
            .unwrap_or_else(|_| unreachable!());
        let cancel = AtomicBool::new(false);
        let observe = |_, _| {
            assert!(
                admission.try_acquire("dns").is_err(),
                "CONTROL lease through reap"
            )
        };
        // Independent child deadline witness intentionally permits a larger owner
        // budget. This legacy call is not an owned DNS budget certificate.
        let result = if child_deadline_only {
            isolated::attempt_http_observed(
                command(fixture, mode),
                request(host, port, timeout),
                Duration::from_secs(2),
                &cancel,
                permit,
                observe,
            )
        } else {
            isolated::attempt_dns_observed(
                command(fixture, mode),
                request(host, port, timeout),
                Duration::from_secs(2),
                &cancel,
                permit,
                observe,
            )
        };
        let reply = result.unwrap_or_else(|e| panic!("CONTROL owner {e:?}"));
        check(&reply.view().unwrap_or_else(|_| unreachable!()));
        drop(reply);
        assert!(
            admission.try_acquire("dns").is_ok(),
            "CONTROL released after reap"
        );
        server.join().unwrap_or_else(|_| unreachable!())
    })
}
/// A child whose DNS stalls, ended by a cancel or by the smaller of the two budgets. `false`: the budget ended
/// before the child was ready, so the run says nothing about a stall (a busy machine takes its time to start a
/// process); the caller tries a larger one.
pub fn stalled(
    fixture: &pki::Fixture,
    cancel_during: bool,
    outer: Duration,
    request_budget: Duration,
) -> bool {
    let admission = Admission::default();
    let permit = admission
        .try_acquire("stall")
        .unwrap_or_else(|_| unreachable!());
    let cancel = AtomicBool::new(false);
    let start = std::time::Instant::now();
    let mut before_reap = false;
    let saw_ready = AtomicBool::new(false);
    let mut pid = None;
    std::thread::scope(|scope| {
        let canceller = scope.spawn(|| {
            if cancel_during {
                while !saw_ready.load(Ordering::Acquire) && start.elapsed() < outer {
                    std::thread::sleep(Duration::from_millis(1));
                }
                cancel.store(true, Ordering::Release);
            }
        });
        let result = isolated::attempt_dns_observed(
            command(fixture, "stall"),
            request("localhost", 9, request_budget),
            outer,
            &cancel,
            permit,
            |stage, process_id| {
                pid = Some(process_id);
                assert!(
                    admission.try_acquire("stall").is_err(),
                    "CONTROL stall lease held"
                );
                match stage {
                    NetworkObservation::BeforeReap => before_reap = true,
                    NetworkObservation::OutputProgress(8) => {
                        saw_ready.store(true, Ordering::Release)
                    }
                    _ => {}
                }
            },
        );
        assert!(
            matches!(result, Err(isolated::Error::Cancelled)) && cancel_during
                || matches!(result, Err(isolated::Error::Deadline)) && !cancel_during,
            "CONTROL stall lifecycle"
        );
        canceller.join().unwrap_or_else(|_| unreachable!());
    });
    let saw_ready = saw_ready.load(Ordering::Acquire);
    assert!(before_reap, "CONTROL held BeforeReap");
    assert!(saw_ready || !cancel_during, "CONTROL READY");
    // The larger budget is twenty seconds: ended by it, this would be later.
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "CONTROL enclosing clamp"
    );
    assert!(
        admission.try_acquire("stall").is_ok(),
        "CONTROL confirmed reap release"
    );
    let pid = rustix::process::Pid::from_raw(
        i32::try_from(pid.unwrap_or_else(|| unreachable!())).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|| unreachable!());
    assert!(
        matches!(
            rustix::process::waitid(
                rustix::process::WaitId::Pid(pid),
                rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOHANG
            ),
            Err(rustix::io::Errno::CHILD)
        ),
        "CONTROL already reaped"
    );
    saw_ready
}
