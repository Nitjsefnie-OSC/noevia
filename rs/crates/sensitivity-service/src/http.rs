use crate::{Failure, Pool, BODY_CAP};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
pub const CONNECTION_CAP: usize = 64;
struct Headers {
    method: String,
    path: String,
    host: Option<String>,
    duplicate_host: bool,
    authorization: Option<String>,
    duplicate_authorization: bool,
    length: Option<String>,
}
async fn headers(socket: &mut TcpStream) -> Result<Headers, ()> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(16384).map_err(|_| ())?;
    while !bytes.ends_with(b"\r\n\r\n") {
        if bytes.len() == 16384 {
            return Err(());
        }
        bytes.push(socket.read_u8().await.map_err(|_| ())?);
    }
    let text: String = bytes.iter().map(|b| char::from(*b)).collect();
    let mut lines = text.split("\r\n");
    let mut first = lines.next().ok_or(())?.split_whitespace();
    let method = first.next().ok_or(())?.to_owned();
    let mut path = first.next().ok_or(())?.to_owned();
    if !matches!(first.next(), Some("HTTP/1.0" | "HTTP/1.1")) || first.next().is_some() {
        return Err(());
    }
    if path.starts_with("//") {
        path = format!("/{}", path.trim_start_matches('/'));
    }
    let mut length = None;
    let mut host = None;
    let mut duplicate_host = false;
    let mut authorization = None;
    let mut duplicate_authorization = false;
    for (n, line) in lines.filter(|s| !s.is_empty()).enumerate() {
        if n >= 99 {
            return Err(());
        }
        let (key, value) = line.split_once(':').ok_or(())?;
        if key.eq_ignore_ascii_case("transfer-encoding") {
            return Err(());
        }
        if key.eq_ignore_ascii_case("host") {
            if host.is_some() {
                duplicate_host = true;
            } else {
                host = Some(value.to_owned());
            }
        }
        if key.eq_ignore_ascii_case("authorization") {
            if authorization.is_some() {
                duplicate_authorization = true;
            } else {
                authorization = Some(value.to_owned());
            }
        }
        if key.eq_ignore_ascii_case("content-length") && length.is_none() {
            length = Some(value.trim_start_matches([' ', '\t']).to_owned());
        }
    }
    Ok(Headers {
        method,
        path,
        host,
        duplicate_host,
        authorization,
        duplicate_authorization,
        length,
    })
}
fn size(value: Option<&str>) -> Result<usize, u16> {
    let value = value.unwrap_or("0").trim();
    let value = value.strip_prefix('+').unwrap_or(value);
    let negative = value.starts_with('-');
    let value = value.strip_prefix('-').unwrap_or(value);
    let mut n = 0usize;
    let mut digit = false;
    let mut overflow = false;
    for b in value.bytes() {
        if b == b'_' && digit {
            digit = false;
            continue;
        }
        if !b.is_ascii_digit() {
            return Err(422);
        }
        digit = true;
        n = n
            .checked_mul(10)
            .and_then(|n| n.checked_add(usize::from(b - b'0')))
            .unwrap_or_else(|| {
                overflow = true;
                BODY_CAP + 1
            });
        if n > BODY_CAP {
            overflow = true;
            n = BODY_CAP + 1;
        }
    }
    if !digit {
        return Err(422);
    }
    if negative || overflow || n == 0 {
        return Err(413);
    }
    Ok(n)
}
async fn bytes_reply(
    socket: &mut TcpStream,
    status: u16,
    kind: &str,
    body: &[u8],
    retry: bool,
    head: bool,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Request Entity Too Large",
        422 => "Unprocessable Entity",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let auth_challenge = if status == 401 {
        "WWW-Authenticate: Bearer\r\n"
    } else {
        ""
    };
    let header=format!("HTTP/1.0 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{}{auth_challenge}Connection: close\r\n\r\n",body.len(),if retry{"Retry-After: 1\r\n"}else{""});
    tokio::time::timeout(Duration::from_secs(3), async {
        socket.write_all(header.as_bytes()).await?;
        if !head {
            socket.write_all(body).await?;
        }
        Ok(())
    })
    .await
    .map_err(|_| std::io::Error::other("response deadline"))?
}
async fn reply(
    socket: &mut TcpStream,
    status: u16,
    body: Value,
    retry: bool,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(&body)?;
    if body.len() > BODY_CAP {
        return Err(std::io::Error::other("response cap"));
    }
    bytes_reply(socket, status, "application/json", &body, retry, false).await
}
fn parse_host_header(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches([' ', '\t']);
    if trimmed.is_empty()
        || trimmed.len() > 261
        || !trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b))
        || trimmed.contains(['/', '\\', '@', '?', '#'])
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if addr.is_empty()
            || !addr
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty()
                || port.len() > 5
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().filter(|p| *p > 0).is_none()
            {
                return None;
            }
        }
        return Some(format!("[{}]", addr.to_ascii_lowercase()));
    }
    if trimmed.contains(['[', ']']) {
        return None;
    }
    let host = match trimmed.split_once(':') {
        Some((host, port)) => {
            if host.is_empty()
                || port.is_empty()
                || port.len() > 5
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().filter(|p| *p > 0).is_none()
            {
                return None;
            }
            host
        }
        None => trimmed,
    };
    Some(host.to_ascii_lowercase())
}

fn host_allowed(headers: &Headers, allowed_hosts: Option<&[String]>) -> bool {
    if headers.duplicate_host {
        return false;
    }
    let Some(raw) = headers.host.as_deref() else {
        return false;
    };
    let Some(host) = parse_host_header(raw) else {
        return false;
    };
    match allowed_hosts {
        None => true,
        Some(allowed) => allowed.iter().any(|entry| entry == &host),
    }
}

fn bearer_authorized(headers: &Headers, expected: &crate::Secret) -> bool {
    if headers.duplicate_authorization {
        return false;
    }
    let Some(raw) = headers.authorization.as_deref() else {
        return false;
    };
    let trimmed = raw.trim_matches([' ', '\t']);
    let Some((scheme, token)) = trimmed.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return false;
    }
    expected.matches(token)
}

async fn connection(mut socket: TcpStream, pool: Arc<Pool>) -> std::io::Result<()> {
    let parsed = tokio::time::timeout(Duration::from_secs(3), headers(&mut socket)).await;
    let Ok(Ok(headers)) = parsed else {
        return reply(&mut socket, 400, json!({"error":"Invalid request"}), false).await;
    };
    let is_head = headers.method == "HEAD";
    // #3096: Host allow-list check on every request before any work (DNS-rebinding defense).
    if !host_allowed(&headers, pool.allowed_hosts()) {
        return bytes_reply(
            &mut socket,
            403,
            "application/json",
            br#"{"error":"Forbidden"}"#,
            false,
            is_head,
        )
        .await;
    }
    // #3096: shared bearer secret check before any work (GET /health stays open for the local
    // container HEALTHCHECK probe, still protected by the Host allow-list above).
    if !(headers.method == "GET" && headers.path == "/health") {
        if let Some(expected) = pool.api_key() {
            if !bearer_authorized(&headers, expected) {
                return bytes_reply(
                    &mut socket,
                    401,
                    "application/json",
                    br#"{"error":"Unauthorized"}"#,
                    false,
                    is_head,
                )
                .await;
            }
        }
    }
    if headers.method == "GET" {
        if headers.path != "/health" {
            return reply(&mut socket, 404, json!({"error":"Unknown route"}), false).await;
        }
        let ready = pool.ready();
        return reply(
            &mut socket,
            if ready { 200 } else { 503 },
            json!({"ready":ready}),
            false,
        )
        .await;
    }
    if headers.method != "POST" {
        let method = headers
            .method
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let body=format!("<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: 501</p>\n        <p>Message: Unsupported method ('{method}').</p>\n        <p>Error code explanation: 501 - Server does not support this operation.</p>\n    </body>\n</html>\n");
        return bytes_reply(
            &mut socket,
            501,
            "text/html;charset=utf-8",
            body.as_bytes(),
            false,
            headers.method == "HEAD",
        )
        .await;
    }
    if headers.path != "/v1/decisions" {
        return reply(&mut socket, 404, json!({"error":"Unknown route"}), false).await;
    }
    let length=match size(headers.length.as_deref()){Ok(n)=>n,Err(status)=>return reply(&mut socket,status,json!({"error":if status==413{"Request too large"}else{"Invalid or over-budget decision request"}}),false).await};
    let mut body = Vec::new();
    body.try_reserve_exact(length)
        .map_err(|_| std::io::Error::other("body allocation"))?;
    body.resize(length, 0);
    if !matches!(
        tokio::time::timeout(Duration::from_secs(3), socket.read_exact(&mut body)).await,
        Ok(Ok(_))
    ) {
        return reply(
            &mut socket,
            503,
            json!({"error":"Decision unavailable"}),
            false,
        )
        .await;
    }
    let mut probe = [0u8; 1];
    let result = tokio::select! {biased;_=socket.read(&mut probe)=>return Ok(()),result=pool.decide(body)=>result};
    match result {
        Ok(body) => reply(&mut socket, 200, body, false).await,
        Err(Failure::Invalid) => {
            reply(
                &mut socket,
                422,
                json!({"error":"Invalid or over-budget decision request"}),
                false,
            )
            .await
        }
        Err(Failure::Busy) => {
            reply(
                &mut socket,
                503,
                json!({"error":"Decision service busy"}),
                true,
            )
            .await
        }
        Err(_) => {
            reply(
                &mut socket,
                503,
                json!({"error":"Decision unavailable"}),
                false,
            )
            .await
        }
    }
}
pub async fn serve_with_shutdown(
    listener: TcpListener,
    pool: Arc<Pool>,
    shutdown: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    let connections = Arc::new(tokio::sync::Semaphore::new(CONNECTION_CAP));
    let mut tasks = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    let mut fatal = tokio::time::interval(Duration::from_millis(50));
    loop {
        let accepted = tokio::select! {_= &mut shutdown=>break,_=fatal.tick()=>{if pool.failed(){break;}continue;},done=tasks.join_next(),if !tasks.is_empty()=>{let _=done;continue;},accepted=listener.accept()=>accepted};
        let (socket, _) = accepted?;
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            drop(socket);
            continue;
        };
        let pool = pool.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let _ = connection(socket, pool).await;
        });
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    pool.stop().await;
    if pool.failed() {
        Err(std::io::Error::other("Laya worker recovery exhausted"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::{parse_allowed_hosts, parse_api_key, Config, Secret};

    fn make_headers(
        host: Option<&str>,
        dup_host: bool,
        auth: Option<&str>,
        dup_auth: bool,
    ) -> Headers {
        Headers {
            method: "POST".into(),
            path: "/v1/decisions".into(),
            host: host.map(str::to_owned),
            duplicate_host: dup_host,
            authorization: auth.map(str::to_owned),
            duplicate_authorization: dup_auth,
            length: None,
        }
    }

    #[test]
    fn host_allowlist_and_bearer_auth_and_redaction() {
        let secret = Secret::new("synthetic-laya-key-123").unwrap();
        assert!(!format!("{secret:?}").contains("synthetic-laya-key-123"));
        assert!(secret.matches("synthetic-laya-key-123"));
        assert!(!secret.matches("synthetic-laya-key-124"));
        assert!(!secret.matches(""));

        let mut cfg = Config::production();
        cfg.api_key = Some(secret.clone());
        assert!(!format!("{cfg:?}").contains("synthetic-laya-key-123"));

        for bad in ["has space", "a\rb", "a\nb", &"k".repeat(257)] {
            let err = Secret::new(bad).unwrap_err();
            assert!(!err.contains(bad), "leaked: {err}");
        }
        assert!(parse_api_key(None).unwrap().is_none());
        assert!(parse_api_key(Some("  ".into())).unwrap().is_none());

        assert!(parse_allowed_hosts(None).unwrap().is_none());
        assert!(parse_allowed_hosts(Some("  \t ".into())).unwrap().is_none());
        assert!(parse_allowed_hosts(Some(",".into())).is_err());
        assert!(parse_allowed_hosts(Some("laya:8040".into())).is_err());

        // When unset (rolling-upgrade opt-in), valid external Host headers pass, while missing,
        // empty, duplicate, and malformed Host headers are still rejected.
        assert!(host_allowed(
            &make_headers(Some("10.250.0.133:18040"), false, None, false),
            None
        ));
        for bad_syntax in ["", "laya:0", "laya:70000", "laya/path", "user@laya:8040"] {
            assert!(
                !host_allowed(&make_headers(Some(bad_syntax), false, None, false), None),
                "expected syntax reject when unset: {bad_syntax}"
            );
        }
        assert!(!host_allowed(&make_headers(None, false, None, false), None));
        assert!(!host_allowed(
            &make_headers(Some("laya"), true, None, false),
            None
        ));

        let hosts = parse_allowed_hosts(Some(
            "laya,localhost,127.0.0.1,::1,pi5.lan,192.168.1.20,[fd00::2]".into(),
        ))
        .unwrap()
        .unwrap();
        for ok in [
            "laya",
            "LAYA:8040",
            "localhost:8040",
            "127.0.0.1:8040",
            "[::1]:8040",
            "pi5.lan:8040",
            "192.168.1.20:8040",
            "[fd00::2]:8040",
        ] {
            assert!(
                host_allowed(&make_headers(Some(ok), false, None, false), Some(&hosts)),
                "expected allowed: {ok}"
            );
        }
        for bad in [
            "evil.example",
            "evil.example:8040",
            "10.250.0.133:18040",
            "laya.evil.example:8040",
            "127.0.0.1.nip.io",
            "laya:0",
            "laya:70000",
            "user@laya:8040",
            "",
        ] {
            assert!(
                !host_allowed(&make_headers(Some(bad), false, None, false), Some(&hosts)),
                "expected refused: {bad}"
            );
        }
        assert!(!host_allowed(
            &make_headers(None, false, None, false),
            Some(&hosts)
        ));
        assert!(!host_allowed(
            &make_headers(Some("laya"), true, None, false),
            Some(&hosts)
        ));

        assert!(bearer_authorized(
            &make_headers(
                Some("laya"),
                false,
                Some(" Bearer synthetic-laya-key-123 "),
                false
            ),
            &secret
        ));
        assert!(!bearer_authorized(
            &make_headers(Some("laya"), false, Some("Bearer wrong"), false),
            &secret
        ));
        assert!(!bearer_authorized(
            &make_headers(Some("laya"), false, None, false),
            &secret
        ));
        assert!(!bearer_authorized(
            &make_headers(
                Some("laya"),
                false,
                Some("Bearer synthetic-laya-key-123"),
                true
            ),
            &secret
        ));
    }
}
