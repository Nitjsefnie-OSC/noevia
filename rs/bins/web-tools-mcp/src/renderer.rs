//! Local transport for the network-isolated Crawl4AI worker.

use crate::auth::AuthToken;
use crate::scrub::url_contains_secret;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use std::time::{Duration, Instant};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const SOCKET: &str = "/run/web-tools-render/render.sock";
const MAX_INPUT: usize = 1024 * 1024;
const MAX_OUTPUT: usize = 64 * 1024;
const MAX_TIME: Duration = Duration::from_secs(9);

pub(crate) struct OfflineRenderer {
    token: AuthToken,
    slots: Semaphore,
}

impl OfflineRenderer {
    pub(crate) fn new(token: AuthToken) -> Self {
        Self {
            token,
            slots: Semaphore::new(2),
        }
    }

    pub(crate) fn url_contains_token(&self, url: &str) -> bool {
        url_contains_secret(url, self.token.as_scrub_secret())
    }

    pub(crate) async fn render(&self, html: &str, deadline: Instant) -> Option<String> {
        if html.len() > MAX_INPUT
            || !html
                .as_bytes()
                .windows(7)
                .any(|window| window.eq_ignore_ascii_case(b"<script"))
        {
            return None;
        }
        let _permit = self.slots.try_acquire().ok()?;
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .min(MAX_TIME);
        tokio::time::timeout(remaining, async {
            let socket = UnixStream::connect(SOCKET).await.ok()?;
            self.request(socket, html).await
        })
        .await
        .ok()
        .flatten()
    }

    async fn request(&self, socket: UnixStream, html: &str) -> Option<String> {
        let (mut client, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
            .await
            .ok()?;
        let request = Request::post("/render")
            .header("host", "crawl4ai")
            .header(
                "authorization",
                format!("Bearer {}", self.token.as_scrub_secret()),
            )
            .header("connection", "close")
            .body(Full::new(Bytes::copy_from_slice(html.as_bytes())))
            .ok()?;

        // Dropping the set aborts the connection driver on cancellation, including timeout.
        let mut driver = JoinSet::new();
        driver.spawn(connection);
        let response = client.send_request(request).await.ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let bytes = Limited::new(response.into_body(), MAX_OUTPUT)
            .collect()
            .await
            .ok()?
            .to_bytes();
        let text = std::str::from_utf8(&bytes).ok()?;
        Some(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::service::service_fn;
    use std::convert::Infallible;

    #[tokio::test]
    async fn unix_transport_authenticates_and_bounds_response() {
        let token = "synthetic-render-test-secret-0123456789";
        let renderer = OfflineRenderer::new(
            AuthToken::parse(token).unwrap_or_else(|err| unreachable!("test token: {err:?}")),
        );
        for (size, expected) in [(16, Some(16)), (MAX_OUTPUT + 1, None)] {
            let (client, server) =
                UnixStream::pair().unwrap_or_else(|err| unreachable!("socket pair: {err}"));
            let serve = tokio::spawn(async move {
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(server),
                        service_fn(move |request: Request<hyper::body::Incoming>| async move {
                            assert_eq!(request.uri().path(), "/render");
                            assert_eq!(request.headers()["host"], "crawl4ai");
                            assert_eq!(
                                request.headers()["authorization"],
                                format!("Bearer {token}")
                            );
                            let input = request
                                .into_body()
                                .collect()
                                .await
                                .unwrap_or_else(|err| unreachable!("request body: {err}"))
                                .to_bytes();
                            assert_eq!(input, "<script></script>");
                            Ok::<_, Infallible>(hyper::Response::new(Full::new(Bytes::from(
                                vec![b'x'; size],
                            ))))
                        }),
                    )
                    .await
            });
            let result = renderer.request(client, "<script></script>").await;
            assert_eq!(result.as_ref().map(String::len), expected);
            let _ = serve
                .await
                .unwrap_or_else(|err| unreachable!("test server: {err}"));
        }
    }
}
