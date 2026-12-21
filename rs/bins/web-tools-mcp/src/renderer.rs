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
        Self { token, slots: Semaphore::new(2) }
    }

    pub(crate) fn url_contains_token(&self, url: &str) -> bool {
        url_contains_secret(url, self.token.as_scrub_secret())
    }

    pub(crate) async fn render(&self, html: &str, deadline: Instant) -> Option<String> {
        if html.len() > MAX_INPUT
            || !html.as_bytes().windows(7).any(|window| window.eq_ignore_ascii_case(b"<script"))
        {
            return None;
        }
        let _permit = self.slots.try_acquire().ok()?;
        let remaining = deadline.saturating_duration_since(Instant::now()).min(MAX_TIME);
        tokio::time::timeout(remaining, self.request(html)).await.ok().flatten()
    }

    async fn request(&self, html: &str) -> Option<String> {
        let socket = UnixStream::connect(SOCKET).await.ok()?;
        let (mut client, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket)).await.ok()?;
        let request = Request::post("/render")
            .header("host", "crawl4ai")
            .header("authorization", format!("Bearer {}", self.token.as_scrub_secret()))
            .header("connection", "close")
            .body(Full::new(Bytes::copy_from_slice(html.as_bytes())))
            .ok()?;

        tokio::select! {
            biased;
            rendered = async {
                let response = client.send_request(request).await.ok()?;
                if response.status() != StatusCode::OK {
                    return None;
                }
                let bytes = Limited::new(response.into_body(), MAX_OUTPUT)
                    .collect().await.ok()?.to_bytes();
                let text = std::str::from_utf8(&bytes).ok()?;
                Some(text.to_owned())
            } => rendered,
            _ = connection => None,
        }
    }
}
