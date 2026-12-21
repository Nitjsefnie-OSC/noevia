//! Self-hosted Streamable-HTTP MCP wrapper service over SearXNG and safe HTTP page reading.
//!
//! PR 1 invariants:
//! - Bearer auth (`WEB_TOOLS_MCP_TOKEN` / `WEB_TOOLS_MCP_TOKEN_FILE`), constant-time SHA-256 compare.
//! - Pre-body `Host`, `Origin`, bearer auth, `Content-Type`, and `Accept` validation.
//! - Bounded pre-auth body cap (1 KiB), post-auth cap (64 KiB), header/body timeouts, and
//!   global + per-token concurrency semaphores (`<= 4`) with fast `429`.
//! - Dial-time SSRF protection (resolve once, verify all answers public, connect to pinned IP).
//! - Hop-by-hop redirect validation (no `https -> http` downgrade, no backslash), scheme/port allowlist.
//! - `robots.txt` respect (fail closed on fetch errors / invalid UTF-8 / 401 / 403 / 5xx; BOM stripped).
//! - Search pacing (`>= 1 req / 5 s`) and deadline-aware per-host pacing with `429` backoff.
//! - Egress scrubbing on outgoing queries and percent-decoded secret rejection on outgoing URLs.
//! - Full non-HTML/HTML sanitization + delimiter-neutralized UNTRUSTED taint envelope (single emit).
//! - Zero JS execution, zero cookies, zero stealth/CAPTCHA bypass, zero Tor.
#![forbid(unsafe_code)]

pub mod auth;
pub mod config;
pub mod fetcher;
pub mod mcp;
pub mod pacer;
mod renderer;
pub mod robots;
pub mod scrub;
pub mod searxng;
pub mod ssrf;
pub mod taint;

use config::Config;
use fetcher::{FetcherSettings, SafeFetcher};
use mcp::{AppState, ConcurrencyLimiter};
use pacer::{HostPacer, SearchPacer};
use robots::RobotsCache;
use searxng::SearxngClient;
use ssrf::{DnsResolver, SystemDnsResolver};
use std::sync::Arc;

/// Constructs the wired [`AppState`] from a validated [`Config`].
pub fn build_state(config: Config) -> Result<Arc<AppState>, String> {
    build_state_with_resolver(config, Arc::new(SystemDnsResolver))
}

/// Constructs the wired [`AppState`] with an injectable [`DnsResolver`] for deterministic tests.
pub fn build_state_with_resolver(
    config: Config,
    resolver: Arc<dyn DnsResolver>,
) -> Result<Arc<AppState>, String> {
    let search_pacer = Arc::new(SearchPacer::new(
        config.search_min_interval,
        config.search_max_queue,
    ));
    let host_pacer = Arc::new(HostPacer::new(config.host_min_interval));
    let robots_cache = Arc::new(RobotsCache::new(config.robots_cache_ttl));
    let own_secret = config.auth_token.as_scrub_secret().to_owned();

    let searxng = Arc::new(SearxngClient::new(
        config.searxng_url.clone(),
        config.search_timeout,
        config.max_results,
        config.allowed_ports.clone(),
        search_pacer,
        config.user_agent.clone(),
        own_secret.clone(),
    ));

    let fetcher = SafeFetcher::new(
        FetcherSettings {
            allowed_ports: config.allowed_ports.clone(),
            max_response_bytes: config.max_response_bytes,
            max_output_chars: config.max_output_chars,
            request_timeout: config.request_timeout,
            robots_timeout: config.robots_timeout,
            max_redirects: config.max_redirects,
            user_agent: config.user_agent,
            own_secret,
        },
        resolver,
        host_pacer,
        robots_cache,
    )?;
    let fetcher = Arc::new(fetcher.with_renderer(config.render_token));

    let limiter = Arc::new(ConcurrencyLimiter::new(
        config.max_concurrent_reads,
        config.max_concurrent_searches,
    ));

    Ok(Arc::new(AppState {
        auth: config.auth_token,
        searxng,
        fetcher,
        allowed_hosts: config.allowed_hosts,
        allowed_origins: config.allowed_origins,
        body_timeout: config.body_timeout,
        header_timeout: config.header_timeout,
        max_connections: config.max_connections,
        limiter,
        max_response_bytes: config.max_response_bytes,
        max_output_chars: config.max_output_chars,
        max_redirects: config.max_redirects,
    }))
}
