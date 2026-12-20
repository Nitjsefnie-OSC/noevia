//! egress-proxy: deny-by-default CONNECT + forward proxy for sandboxed coding tasks.
//!
//! Native profile (explicit; no legacy grant/key fallback):
//! `--native-control-v1 --control-key-file <absolute-path> --control-key-uid <uid>`
//! `--control-key-gid <positive-gid> --listen <specific-address:port>`.
//! Matching environment fields are CODE_EGRESS_CONTROL_KEY_FILE/_UID/_GID.
//! Missing/invalid current keys leave the native process UNREADY: only a fresh
//! authenticated Ready can install authority. `--capabilities` is side-effect-free
//! build metadata, not a readiness proof. Existing CLI below is the historical
//! legacy profile; selected production pairing remains separately qualified.
//!
//! ```text
//! egress-proxy [--grants <file.json>] [--grant-key-file <file>] [--listen <addr:port>]
//!              [--max-connections <n>] [--max-connections-per-task <n>] [--tunnel-idle-ms <ms>]
//! ```
//! Signed grants (noevia `docs/egress-grant-contract.md`): `--grant-key-file` /
//! `CODE_EGRESS_GRANT_KEY_FILE` names a file holding the 64-hex-digit HMAC key the web derives
//! and writes; `CODE_EGRESS_GRANT_KEY` (the hex itself) is the fallback. The file is re-read
//! every few seconds, so it may appear after the proxy starts. At least one of a grants file
//! or a grant key is required. `CODE_EGRESS_BIND` may be a host name (a compose network
//! alias): it is resolved once at start, so the proxy listens only on that network.
//! Environment fallbacks (the JS proxy's names): `CODE_EGRESS_GRANTS_FILE`,
//! `CODE_EGRESS_BIND` (default 127.0.0.1) + `CODE_EGRESS_PORT`, `CODE_EGRESS_MAX_CONNECTIONS` (default 256),
//! `CODE_EGRESS_MAX_CONNECTIONS_PER_TASK` (default 64; over it, 429), `CODE_EGRESS_TUNNEL_IDLE_MS` (default 600000: an idle CONNECT tunnel closes after 10 min).
//! The grants file is `{"token","task","domains":[...],"expiresIdleMs"?}` or an array of them.
//! Dark: noevia runs it only when the owner sets CODE_EGRESS_IMPL=rust (noevia#926).
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use egress::{Grant, GrantKey};
use egress_proxy::control::{engine::Engine, keyfile::KeyFile};
use egress_proxy::dns::{serve_dns, validate_dns_bind, SystemLookup};
use egress_proxy::ingress::{serve_ingress, validate_ingress_bind, IngressConfig};
use egress_proxy::{parse_grants_with_options, stderr_log, KeySource, Limits, ProxyBuilder};
use std::{path::PathBuf, sync::Arc};

struct NativeProfile {
    path: PathBuf,
    uid: u32,
    gid: u32,
}
struct IngressForward {
    listen: SocketAddr,
    config: IngressConfig,
}
struct Args {
    native: Option<NativeProfile>,
    grants: Option<String>,
    static_grant: Option<Grant>,
    allow_public_any: bool,
    ingress: Option<IngressForward>,
    dns_listen: Option<SocketAddr>,
    dns_allow_ipv6: bool,
    key: Option<KeySource>,
    listen: SocketAddr,
    max_connections: usize,
    max_connections_per_task: usize,
    tunnel_idle: Duration,
}

fn parse_args() -> Result<Args, String> {
    let args = std::env::args_os()
        .skip(1)
        .map(|v| {
            v.into_string()
                .map_err(|_| "arguments must be UTF-8".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    parse_options(args, &|key| std::env::var(key).ok())
}
fn parse_options(args: Vec<String>, env: &impl Fn(&str) -> Option<String>) -> Result<Args, String> {
    let mut grants = env("CODE_EGRESS_GRANTS_FILE");
    let mut native = false;
    let mut control_path = env("CODE_EGRESS_CONTROL_KEY_FILE");
    let mut control_uid = env("CODE_EGRESS_CONTROL_KEY_UID");
    let mut control_gid = env("CODE_EGRESS_CONTROL_KEY_GID");
    let mut key_file = env("CODE_EGRESS_GRANT_KEY_FILE").filter(|v| !v.trim().is_empty());
    let mut listen: Option<String> = None;
    let mut max_connections = env("CODE_EGRESS_MAX_CONNECTIONS");
    let mut per_task = env("CODE_EGRESS_MAX_CONNECTIONS_PER_TASK");
    let mut tunnel_idle = env("CODE_EGRESS_TUNNEL_IDLE_MS");
    let raw_allow_public_any = env("CODE_EGRESS_ALLOW_PUBLIC_ANY").filter(|v| !v.trim().is_empty());
    let mut allow_public_any = raw_allow_public_any.as_deref() == Some("1");
    let static_token = env("CODE_EGRESS_STATIC_TOKEN").filter(|v| !v.is_empty());
    let static_task = env("CODE_EGRESS_STATIC_TASK").filter(|v| !v.trim().is_empty());
    let static_domains = env("CODE_EGRESS_STATIC_DOMAINS").filter(|v| !v.trim().is_empty());
    let raw_static_public_any =
        env("CODE_EGRESS_STATIC_PUBLIC_ANY").filter(|v| !v.trim().is_empty());
    let static_public_any = raw_static_public_any.as_deref() == Some("1");
    let ingress_bind = env("CODE_EGRESS_INGRESS_BIND").filter(|v| !v.trim().is_empty());
    let ingress_port = env("CODE_EGRESS_INGRESS_PORT").filter(|v| !v.trim().is_empty());
    let ingress_upstream = env("CODE_EGRESS_INGRESS_UPSTREAM").filter(|v| !v.trim().is_empty());
    let ingress_token = env("CODE_EGRESS_INGRESS_TOKEN").filter(|v| !v.is_empty());
    let ingress_upstream_token =
        env("CODE_EGRESS_INGRESS_UPSTREAM_TOKEN").filter(|v| !v.is_empty());
    let dns_bind = env("CODE_EGRESS_DNS_BIND").filter(|v| !v.trim().is_empty());
    let dns_port = env("CODE_EGRESS_DNS_PORT").filter(|v| !v.trim().is_empty());
    let raw_dns_allow_ipv6 = env("CODE_EGRESS_DNS_ALLOW_IPV6").filter(|v| !v.trim().is_empty());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--native-control-v1" => native = true,
            "--allow-public-any" => allow_public_any = true,
            "--control-key-file" => control_path = Some(value(&mut it)?),
            "--control-key-uid" => control_uid = Some(value(&mut it)?),
            "--control-key-gid" => control_gid = Some(value(&mut it)?),
            "--grants" => grants = Some(value(&mut it)?),
            "--grant-key-file" => key_file = Some(value(&mut it)?),
            "--listen" => listen = Some(value(&mut it)?),
            "--max-connections" => max_connections = Some(value(&mut it)?),
            "--max-connections-per-task" => per_task = Some(value(&mut it)?),
            "--tunnel-idle-ms" => tunnel_idle = Some(value(&mut it)?),
            "-h" | "--help" => {
                return Err(
                    "usage: egress-proxy --native-control-v1 --control-key-file <absolute> \
                     --control-key-uid <uid> --control-key-gid <gid> [--listen <addr:port>]; \
                     or --capabilities; legacy: [--grants <file.json>] [--grant-key-file <file>] \
                     [--listen <addr:port>] \
                     [--max-connections <n>] [--max-connections-per-task <n>] \
                     [--tunnel-idle-ms <ms>]"
                        .into(),
                )
            }
            _ => return Err("unknown argument".into()),
        }
    }
    let raw_key = env("CODE_EGRESS_GRANT_KEY").filter(|v| !v.trim().is_empty());
    let profile = if native {
        if grants.is_some()
            || key_file.is_some()
            || raw_key.is_some()
            || allow_public_any
            || raw_allow_public_any.is_some()
            || static_token.is_some()
            || static_task.is_some()
            || static_domains.is_some()
            || static_public_any
            || raw_static_public_any.is_some()
            || ingress_bind.is_some()
            || ingress_port.is_some()
            || ingress_upstream.is_some()
            || ingress_token.is_some()
            || ingress_upstream_token.is_some()
            || dns_bind.is_some()
            || dns_port.is_some()
            || raw_dns_allow_ipv6.is_some()
        {
            return Err("native control refuses legacy grants and keys".into());
        }
        let path = PathBuf::from(control_path.ok_or("missing native control key file")?);
        let uid = identity(control_uid.ok_or("missing native control key uid")?, false)?;
        let gid = identity(control_gid.ok_or("missing native control key gid")?, true)?;
        KeyFile::new(&path, uid, gid).map_err(|_| "invalid native key-file configuration")?;
        Some(NativeProfile { path, uid, gid })
    } else {
        if control_path.is_some() || control_uid.is_some() || control_gid.is_some() {
            return Err("native key profile requires explicit native mode".into());
        }
        None
    };
    let key = if profile.is_some() {
        None
    } else {
        match key_file {
            Some(path) => Some(KeySource::File(path.into())),
            None => raw_key
                .map(|hex| {
                    GrantKey::from_hex(hex.trim())
                        .map(KeySource::Static)
                        .map_err(|_| "invalid legacy grant key".to_owned())
                })
                .transpose()?,
        }
    };
    let static_grant = if let Some(tok) = static_token {
        if tok.len() < 16 || tok.bytes().any(|c| c.is_ascii_control() || c == b' ') {
            return Err(
                "static grant token must be at least 16 printable bytes without spaces".into(),
            );
        }
        let task_id = static_task
            .ok_or("CODE_EGRESS_STATIC_TASK is required with CODE_EGRESS_STATIC_TOKEN")?
            .trim()
            .to_owned();
        if static_public_any && !allow_public_any {
            return Err(
                "CODE_EGRESS_STATIC_PUBLIC_ANY requires CODE_EGRESS_ALLOW_PUBLIC_ANY=1".into(),
            );
        }
        let domains: Vec<String> = static_domains
            .map(|s| {
                s.split(',')
                    .map(|d| d.trim().to_owned())
                    .filter(|d| !d.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if static_public_any && !domains.is_empty() {
            return Err(
                "CODE_EGRESS_STATIC_PUBLIC_ANY cannot be combined with CODE_EGRESS_STATIC_DOMAINS"
                    .into(),
            );
        }
        if !static_public_any && domains.is_empty() {
            return Err("static grant requires CODE_EGRESS_STATIC_DOMAINS or CODE_EGRESS_STATIC_PUBLIC_ANY=1".into());
        }
        for d in &domains {
            if d.trim_start().starts_with(egress::EXACT_HOST_PREFIX)
                && egress::parse_exact_host(d).is_none()
            {
                return Err(format!(
                    "CODE_EGRESS_STATIC_DOMAINS: invalid exact-host entry {d:?}"
                ));
            }
        }
        Some(Grant {
            token: tok,
            task_id,
            domains,
            idle_ttl_ms: 0,
            public_any: static_public_any,
            no_expire: true,
        })
    } else if static_task.is_some() || static_domains.is_some() || static_public_any {
        return Err("CODE_EGRESS_STATIC_TOKEN is required for static env grants".into());
    } else {
        None
    };
    let ingress = match (
        ingress_bind,
        ingress_port,
        ingress_upstream,
        ingress_token,
        ingress_upstream_token,
    ) {
        (None, None, None, None, None) => None,
        (Some(ibind), Some(iport), Some(iup), Some(itok), iup_tok) => {
            let resolved = resolve_bind(ibind.trim())?;
            let addr_str = if resolved.contains(':') {
                format!("[{}]:{}", resolved, iport.trim())
            } else {
                format!("{}:{}", resolved, iport.trim())
            };
            let listen = addr_str
                .parse::<SocketAddr>()
                .map_err(|_| "invalid ingress listen address")?;
            validate_ingress_bind(&ibind, listen)?;
            let config = IngressConfig::new(iup.trim().to_owned(), itok, iup_tok)?;
            Some(IngressForward { listen, config })
        }
        _ => {
            return Err(
                "CODE_EGRESS_INGRESS_BIND, CODE_EGRESS_INGRESS_PORT, CODE_EGRESS_INGRESS_UPSTREAM and CODE_EGRESS_INGRESS_TOKEN must all be set together"
                    .into(),
            )
        }
    };
    let dns_allow_ipv6 = match raw_dns_allow_ipv6.as_deref().map(str::trim) {
        None | Some("0") | Some("false") => false,
        Some("1") | Some("true") => true,
        Some(_) => return Err("CODE_EGRESS_DNS_ALLOW_IPV6 must be 0/1/true/false".into()),
    };
    let dns_listen = match (dns_bind, dns_port) {
        (None, None) => {
            if raw_dns_allow_ipv6.is_some() {
                return Err(
                    "CODE_EGRESS_DNS_ALLOW_IPV6 requires CODE_EGRESS_DNS_BIND and CODE_EGRESS_DNS_PORT"
                        .into(),
                );
            }
            None
        }
        (Some(dbind), Some(dport)) => {
            if !allow_public_any {
                return Err("CODE_EGRESS_DNS_BIND requires CODE_EGRESS_ALLOW_PUBLIC_ANY=1".into());
            }
            let resolved = resolve_bind(dbind.trim())?;
            let addr_str = if resolved.contains(':') {
                format!("[{}]:{}", resolved, dport.trim())
            } else {
                format!("{}:{}", resolved, dport.trim())
            };
            let listen = addr_str
                .parse::<SocketAddr>()
                .map_err(|_| "invalid dns listen address")?;
            validate_dns_bind(&dbind, listen)?;
            Some(listen)
        }
        _ => {
            return Err("CODE_EGRESS_DNS_BIND and CODE_EGRESS_DNS_PORT must be set together".into())
        }
    };
    if profile.is_none() && grants.is_none() && key.is_none() && static_grant.is_none() {
        return Err("no grants: no grant authority configured".into());
    }
    let listen = match listen {
        Some(l) => l,
        None => {
            let port = env("CODE_EGRESS_PORT").ok_or("no listen address")?;
            let bind = env("CODE_EGRESS_BIND").unwrap_or_else(|| "127.0.0.1".into());
            let bind = resolve_bind(bind.trim())?;
            if bind.contains(':') {
                format!("[{}]:{}", bind, port.trim())
            } else {
                format!("{}:{}", bind, port.trim())
            }
        }
    };
    let listen = listen
        .parse::<SocketAddr>()
        .map_err(|_| "invalid listen address")?;
    let max_connections = match max_connections {
        None => Limits::default().max_connections,
        Some(n) => n
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or("max connections must be a positive integer")?,
    };
    let max_connections_per_task = match per_task {
        None => Limits::default().max_connections_per_task,
        Some(n) => n
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or("max connections per task must be a positive integer")?,
    };
    let tunnel_idle = match tunnel_idle {
        None => Limits::default().tunnel_idle_timeout,
        Some(n) => n
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&n| n > 0)
            .map(Duration::from_millis)
            .ok_or("tunnel idle timeout must be a positive integer (ms)")?,
    };
    if profile.is_some()
        && (listen.ip().is_unspecified() || max_connections > 256 || max_connections_per_task != 64)
    {
        return Err("unsupported native listener profile".into());
    }
    Ok(Args {
        native: profile,
        grants,
        static_grant,
        allow_public_any,
        ingress,
        dns_listen,
        dns_allow_ipv6,
        key,
        listen,
        max_connections,
        max_connections_per_task,
        tunnel_idle,
    })
}

fn value(it: &mut impl Iterator<Item = String>) -> Result<String, String> {
    it.next()
        .filter(|v| !v.starts_with("--"))
        .ok_or_else(|| "missing argument value".into())
}
fn identity(raw: String, positive: bool) -> Result<u32, String> {
    let n = raw
        .parse::<u32>()
        .map_err(|_| "invalid native key identity")?;
    if raw != n.to_string() || n == u32::MAX || (positive && n == 0) {
        return Err("invalid native key identity".into());
    }
    Ok(n)
}
fn capabilities() -> serde_json::Value {
    let supported = cfg!(unix);
    let capabilities = if supported {
        vec![egress::control::CAPABILITY]
    } else {
        Vec::new()
    };
    serde_json::json!({"version":1,"probe":"source-capability","capabilities":capabilities,"nativeControl":supported,"sessionLeaseMs":15000,"renewalMs":5000,"readiness":"requires-authenticated-ready"})
}
async fn run_native(args: Args, profile: NativeProfile) -> ExitCode {
    let provider = match KeyFile::new(&profile.path, profile.uid, profile.gid) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("invalid native key-file configuration");
            return ExitCode::from(2);
        }
    };
    let engine = match Engine::waiting(Arc::new(provider)) {
        Ok(v) => Arc::new(v),
        Err(_) => {
            eprintln!("native controller unavailable");
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(args.listen).await {
        Ok(v) => v,
        Err(_) => {
            eprintln!("native listener unavailable");
            return ExitCode::FAILURE;
        }
    };
    let log = stderr_log();
    log(
        serde_json::json!({"event":"egress.listening","bind":listener.local_addr().ok().map(|v|v.to_string()),"mode":egress::control::CAPABILITY,"authority":"requires-authenticated-ready"}),
    );
    let limits = Limits {
        max_connections: args.max_connections,
        max_connections_per_task: args.max_connections_per_task,
        tunnel_idle_timeout: args.tunnel_idle,
        ..Limits::default()
    };
    let proxy = ProxyBuilder::new(vec![]).limits(limits).log(log).build();
    match proxy.serve_native(listener, engine).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("native listener stopped");
            ExitCode::FAILURE
        }
    }
}

/// An IP stays as is; a name (a compose alias) is resolved once to its first address, so the
/// proxy binds one network only. A name that does not resolve is an error, never 0.0.0.0.
fn resolve_bind(bind: &str) -> Result<String, String> {
    if bind.parse::<std::net::IpAddr>().is_ok() {
        return Ok(bind.to_owned());
    }
    use std::net::ToSocketAddrs;
    (bind, 0u16)
        .to_socket_addrs()
        .map_err(|_| "bind name is unavailable".to_owned())?
        .next()
        .map(|a| a.ip().to_string())
        .ok_or_else(|| "bind name has no address".to_owned())
}

fn main() -> ExitCode {
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--capabilities")])
    {
        println!("{}", capabilities());
        return ExitCode::SUCCESS;
    }
    let mut args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("egress-proxy: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(profile) = args.native.take() {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(v) => v,
            Err(_) => {
                eprintln!("native runtime unavailable");
                return ExitCode::FAILURE;
            }
        };
        return runtime.block_on(run_native(args, profile));
    }
    let mut grants = match &args.grants {
        None => Vec::new(),
        Some(path) => match std::fs::read_to_string(path)
            .map_err(|e| format!("grants file {path:?}: {e}"))
            .and_then(|t| parse_grants_with_options(&t, args.allow_public_any))
        {
            Ok(g) => g,
            Err(e) => {
                eprintln!("egress-proxy: {e}");
                return ExitCode::from(2);
            }
        },
    };
    if let Some(sg) = args.static_grant {
        grants.push(sg);
    }
    let sweep_every = grants
        .iter()
        .filter(|g| !g.no_expire && g.idle_ttl_ms > 0)
        .map(|g| g.idle_ttl_ms)
        .min()
        .unwrap_or(60_000)
        .min(if args.key.is_some() { 5_000 } else { 60_000 })
        .clamp(100, 60_000);
    let signed = args.key.is_some();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("egress-proxy: runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(args.listen).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!(
                    "{}",
                    serde_json::json!({ "event": "egress.bind_failed", "error": e.to_string() })
                );
                return ExitCode::FAILURE;
            }
        };
        let log = stderr_log();
        let bound = listener.local_addr().map(|a| a.to_string()).ok();
        log(
            serde_json::json!({ "event": "egress.listening", "bind": bound,
            "grants": grants.len(), "signedGrants": signed }),
        );
        let limits = Limits {
            max_connections: args.max_connections,
            max_connections_per_task: args.max_connections_per_task,
            tunnel_idle_timeout: args.tunnel_idle,
            ..Limits::default()
        };
        let mut builder = ProxyBuilder::new(grants).limits(limits).log(log);
        if let Some(k) = args.key {
            builder = builder.grant_key(k);
        }
        let proxy = builder.build();
        let sweeper = proxy.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(sweep_every));
            loop {
                tick.tick().await;
                sweeper.sweep();
            }
        });
        if let Some(ingress) = args.ingress {
            let ingress_listener = match tokio::net::TcpListener::bind(ingress.listen).await {
                Ok(l) => l,
                Err(e) => {
                    eprintln!(
                        "{}",
                        serde_json::json!({ "event": "egress.ingress_bind_failed", "error": e.to_string() })
                    );
                    return ExitCode::FAILURE;
                }
            };
            tokio::spawn(serve_ingress(ingress_listener, ingress.config));
        }
        if let Some(dns_addr) = args.dns_listen {
            let dns_sock = match tokio::net::UdpSocket::bind(dns_addr).await {
                Ok(s) => s,
                Err(e) => {
                    eprintln!(
                        "{}",
                        serde_json::json!({ "event": "egress.dns_bind_failed", "error": e.to_string() })
                    );
                    return ExitCode::FAILURE;
                }
            };
            tokio::spawn(serve_dns(dns_sock, Arc::new(SystemLookup), !args.dns_allow_ipv6));
        }
        proxy.serve(listener).await;
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(items: &[&str], variables: &[(&str, &str)]) -> Result<Args, String> {
        parse_options(items.iter().map(|v| v.to_string()).collect(), &|name| {
            variables
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        })
    }
    #[cfg(unix)]
    #[test]
    fn native_profile_requires_explicit_mode_and_canonical_identity() {
        let args = options(
            &[
                "--native-control-v1",
                "--control-key-file",
                "/tmp/control.key",
                "--control-key-uid",
                "0",
                "--control-key-gid",
                "60101",
                "--listen",
                "127.0.0.1:0",
            ],
            &[],
        )
        .ok();
        assert!(args.as_ref().is_some_and(|a| a
            .native
            .as_ref()
            .is_some_and(|n| n.uid == 0 && n.gid == 60101)
            && a.key.is_none()
            && a.grants.is_none()));
        assert!(options(
            &[
                "--control-key-file",
                "/tmp/control.key",
                "--listen",
                "127.0.0.1:1"
            ],
            &[]
        )
        .is_err());
        for raw in ["+0", "00", " 0", "4294967295", "4294967296", "-1"] {
            assert!(identity(raw.into(), false).is_err());
        }
        assert!(identity("0".into(), true).is_err());
    }
    #[test]
    fn native_mode_never_falls_back_to_legacy_or_missing_argument_values() {
        let base = [
            "--native-control-v1",
            "--control-key-file",
            "/tmp/control.key",
            "--control-key-uid",
            "0",
            "--control-key-gid",
            "60101",
            "--listen",
            "127.0.0.1:1",
        ];
        for key in [
            "CODE_EGRESS_GRANTS_FILE",
            "CODE_EGRESS_GRANT_KEY_FILE",
            "CODE_EGRESS_GRANT_KEY",
        ] {
            assert!(options(&base, &[(key, "synthetic-private-input")]).is_err());
        }
        assert!(options(
            &["--native-control-v1", "--control-key-file"],
            &[("CODE_EGRESS_GRANT_KEY", "07")]
        )
        .is_err());
        assert!(options(
            &["--grant-key-file", "--native-control-v1"],
            &[("CODE_EGRESS_GRANT_KEY", "07")]
        )
        .is_err());
    }
    #[cfg(unix)]
    #[test]
    fn native_config_refuses_wildcard_and_unsupported_resource_profile() {
        let base = [
            "--native-control-v1",
            "--control-key-file",
            "/tmp/control.key",
            "--control-key-uid",
            "0",
            "--control-key-gid",
            "60101",
        ];
        for addr in ["0.0.0.0:3001", "[::]:3001"] {
            let mut args = base.to_vec();
            args.extend(["--listen", addr]);
            assert!(options(&args, &[]).is_err());
        }
        for (flag, value) in [
            ("--max-connections", "257"),
            ("--max-connections-per-task", "65"),
        ] {
            let mut args = base.to_vec();
            args.extend(["--listen", "127.0.0.1:1", flag, value]);
            assert!(options(&args, &[]).is_err());
        }
    }
    #[test]
    fn capability_probe_is_static_metadata_and_errors_redact_input() {
        let probe = capabilities();
        assert_eq!(
            probe.get("nativeControl"),
            Some(&serde_json::json!(cfg!(unix)))
        );
        assert_eq!(
            probe.get("readiness"),
            Some(&serde_json::json!("requires-authenticated-ready"))
        );
        let err = options(&["synthetic-private-input"], &[]).err();
        assert!(err.is_some_and(|e| !e.contains("synthetic-private-input")));
    }
    #[test]
    fn historical_legacy_profile_is_not_implicitly_native() {
        let parsed = options(
            &["--grants", "/tmp/oracle.json", "--listen", "127.0.0.1:1"],
            &[],
        )
        .ok();
        assert!(parsed.is_some_and(|a| a.native.is_none() && a.grants.is_some()));
    }

    #[test]
    fn static_public_any_requires_explicit_opt_in_and_strong_token() {
        // Without CODE_EGRESS_ALLOW_PUBLIC_ANY=1, static publicAny is refused.
        assert!(options(
            &["--listen", "127.0.0.1:1"],
            &[
                ("CODE_EGRESS_STATIC_TOKEN", "strong-crawl-token-0123456789"),
                ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
                ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ]
        )
        .is_err());

        // Short token is refused fail-closed.
        assert!(options(
            &["--listen", "127.0.0.1:1"],
            &[
                ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
                ("CODE_EGRESS_STATIC_TOKEN", "too-short"),
                ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
                ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ]
        )
        .is_err());

        // With explicit opt-in and strong token, yields non-expiring public_any grant.
        let parsed = options(
            &["--listen", "127.0.0.1:1"],
            &[
                ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
                ("CODE_EGRESS_STATIC_TOKEN", "strong-crawl-token-0123456789"),
                ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
                ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ],
        )
        .ok();
        assert!(parsed.is_some_and(|a| a.allow_public_any
            && a.static_grant
                .is_some_and(|g| g.public_any && g.no_expire && g.task_id == "crawl4ai")));
    }

    #[test]
    fn static_domain_grant_from_env_never_expires() {
        let parsed = options(
            &["--listen", "127.0.0.1:1"],
            &[
                ("CODE_EGRESS_STATIC_TOKEN", "strong-searx-token-0123456789"),
                ("CODE_EGRESS_STATIC_TASK", "searxng"),
                (
                    "CODE_EGRESS_STATIC_DOMAINS",
                    "duckduckgo.com, wikipedia.org",
                ),
            ],
        )
        .ok();
        assert!(parsed.is_some_and(|a| !a.allow_public_any
            && a.static_grant.is_some_and(|g| !g.public_any
                && g.no_expire
                && g.domains == vec!["duckduckgo.com", "wikipedia.org"])));
    }
    #[test]
    fn static_domain_grant_accepts_exact_hosts_and_rejects_malformed() {
        let parsed = options(
            &["--listen", "127.0.0.1:1"],
            &[
                ("CODE_EGRESS_STATIC_TOKEN", "strong-searx-token-0123456789"),
                ("CODE_EGRESS_STATIC_TASK", "cli-codex"),
                (
                    "CODE_EGRESS_STATIC_DOMAINS",
                    "=auth.openai.com, =chatgpt.com, example.com",
                ),
            ],
        )
        .ok();
        assert!(parsed.is_some_and(|a| a.static_grant.is_some_and(|g| {
            g.domains == vec!["=auth.openai.com", "=chatgpt.com", "example.com"]
        })));
        for bad in [
            "=",
            "=.chatgpt.com",
            "=*.chatgpt.com",
            "= chatgpt.com",
            "=127.0.0.1",
        ] {
            let res = options(
                &["--listen", "127.0.0.1:1"],
                &[
                    ("CODE_EGRESS_STATIC_TOKEN", "strong-searx-token-0123456789"),
                    ("CODE_EGRESS_STATIC_TASK", "cli-codex"),
                    ("CODE_EGRESS_STATIC_DOMAINS", bad),
                ],
            );
            assert!(res.is_err(), "accepted {bad:?}");
        }
    }
    #[cfg(unix)]
    #[test]
    fn native_control_refuses_all_public_any_static_and_ingress_env_vars() {
        let base = [
            "--native-control-v1",
            "--control-key-file",
            "/tmp/control.key",
            "--control-key-uid",
            "0",
            "--control-key-gid",
            "60101",
            "--listen",
            "127.0.0.1:1",
        ];
        for (key, val) in [
            ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "true"),
            (
                "CODE_EGRESS_STATIC_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
            ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
            ("CODE_EGRESS_STATIC_DOMAINS", "example.com"),
            ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_INGRESS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_INGRESS_PORT", "11235"),
            ("CODE_EGRESS_INGRESS_UPSTREAM", "crawl4ai:11235"),
            (
                "CODE_EGRESS_INGRESS_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
            (
                "CODE_EGRESS_INGRESS_UPSTREAM_TOKEN",
                "fedcba9876543210fedcba9876543210",
            ),
        ] {
            let err = options(&base, &[(key, val)]).err();
            assert!(err.is_some(), "native-control must refuse {key}={val}");
        }
        assert!(
            options(
                &[
                    "--native-control-v1",
                    "--allow-public-any",
                    "--control-key-file",
                    "/tmp/control.key",
                    "--control-key-uid",
                    "0",
                    "--control-key-gid",
                    "60101",
                    "--listen",
                    "127.0.0.1:1",
                ],
                &[]
            )
            .is_err(),
            "native-control must refuse --allow-public-any flag"
        );
    }

    #[test]
    fn ingress_refuses_wildcard_bind_and_missing_or_weak_tokens() {
        let base_env = [
            ("CODE_EGRESS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_PORT", "8043"),
            ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
            (
                "CODE_EGRESS_STATIC_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
        ];
        for bad_bind in ["0.0.0.0", "::", "[::]"] {
            let mut env = base_env.to_vec();
            env.push(("CODE_EGRESS_INGRESS_BIND", bad_bind));
            env.push(("CODE_EGRESS_INGRESS_PORT", "11235"));
            env.push(("CODE_EGRESS_INGRESS_UPSTREAM", "127.0.0.1:11235"));
            env.push(("CODE_EGRESS_INGRESS_TOKEN", "ingress-secret-token-123456"));
            assert!(
                options(&[], &env).is_err(),
                "ingress must refuse wildcard bind {bad_bind}"
            );
        }
        {
            let mut env = base_env.to_vec();
            env.push(("CODE_EGRESS_INGRESS_BIND", "127.0.0.1"));
            env.push(("CODE_EGRESS_INGRESS_PORT", "11235"));
            env.push(("CODE_EGRESS_INGRESS_UPSTREAM", "127.0.0.1:11235"));
            assert!(
                options(&[], &env).is_err(),
                "missing ingress token must fail"
            );
        }
        {
            let mut env = base_env.to_vec();
            env.push(("CODE_EGRESS_INGRESS_BIND", "127.0.0.1"));
            env.push(("CODE_EGRESS_INGRESS_PORT", "11235"));
            env.push(("CODE_EGRESS_INGRESS_UPSTREAM", "127.0.0.1:11235"));
            env.push(("CODE_EGRESS_INGRESS_TOKEN", "too-short"));
            assert!(options(&[], &env).is_err(), "short ingress token must fail");
        }
        {
            let mut env = base_env.to_vec();
            env.push(("CODE_EGRESS_INGRESS_BIND", "127.0.0.1"));
            env.push(("CODE_EGRESS_INGRESS_PORT", "11235"));
            env.push(("CODE_EGRESS_INGRESS_UPSTREAM", "127.0.0.1:11235"));
            env.push(("CODE_EGRESS_INGRESS_TOKEN", "ingress-secret-token-123456"));
            env.push((
                "CODE_EGRESS_INGRESS_UPSTREAM_TOKEN",
                "crawl4ai-api-token-abcdef0123",
            ));
            let parsed = options(&[], &env).ok();
            assert!(parsed.is_some_and(|a| a.ingress.is_some()));
        }
    }
    #[test]
    fn dns_responder_requires_public_any_and_refuses_wildcard_bind() {
        let base_no_public = [
            ("CODE_EGRESS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_PORT", "8042"),
            ("CODE_EGRESS_STATIC_TASK", "searxng"),
            ("CODE_EGRESS_STATIC_DOMAINS", "example.com"),
            (
                "CODE_EGRESS_STATIC_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
            ("CODE_EGRESS_DNS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_DNS_PORT", "5353"),
            ("CODE_EGRESS_DNS_ALLOW_IPV6", "1"),
        ];
        assert!(
            options(&[], &base_no_public).is_err(),
            "DNS responder must require CODE_EGRESS_ALLOW_PUBLIC_ANY=1"
        );
        let wildcard_env = [
            ("CODE_EGRESS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_PORT", "8043"),
            ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
            (
                "CODE_EGRESS_STATIC_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
            ("CODE_EGRESS_DNS_BIND", "0.0.0.0"),
            ("CODE_EGRESS_DNS_PORT", "5353"),
        ];
        assert!(
            options(&[], &wildcard_env).is_err(),
            "DNS responder must refuse wildcard bind"
        );
        let ok_env = [
            ("CODE_EGRESS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_PORT", "8043"),
            ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
            (
                "CODE_EGRESS_STATIC_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
            ("CODE_EGRESS_DNS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_DNS_PORT", "5353"),
        ];
        assert!(options(&[], &ok_env).is_ok_and(|a| a.dns_listen.is_some() && !a.dns_allow_ipv6));
        let mut ok_v6 = ok_env.to_vec();
        ok_v6.push(("CODE_EGRESS_DNS_ALLOW_IPV6", "1"));
        assert!(options(&[], &ok_v6).is_ok_and(|a| a.dns_listen.is_some() && a.dns_allow_ipv6));
        let mut bad_v6 = ok_env.to_vec();
        bad_v6.push(("CODE_EGRESS_DNS_ALLOW_IPV6", "maybe"));
        assert!(options(&[], &bad_v6).is_err());
        let orphan_v6 = [
            ("CODE_EGRESS_BIND", "127.0.0.1"),
            ("CODE_EGRESS_PORT", "8043"),
            ("CODE_EGRESS_ALLOW_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_PUBLIC_ANY", "1"),
            ("CODE_EGRESS_STATIC_TASK", "crawl4ai"),
            (
                "CODE_EGRESS_STATIC_TOKEN",
                "0123456789abcdef0123456789abcdef",
            ),
            ("CODE_EGRESS_DNS_ALLOW_IPV6", "1"),
        ];
        assert!(options(&[], &orphan_v6).is_err());
    }
}
