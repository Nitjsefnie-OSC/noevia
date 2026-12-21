//! Self-hosted Streamable-HTTP MCP wrapper service over SearXNG and safe HTTP page reading.
//!
//! PR 1 invariants:
//! - Bearer auth (`WEB_TOOLS_MCP_TOKEN` / `WEB_TOOLS_MCP_TOKEN_FILE`), constant-time SHA-256 compare.
//! - Dial-time SSRF protection (resolve once, verify all answers public, connect to pinned IP).
//! - Hop-by-hop redirect validation, scheme/port allowlist, parser-differential checks.
//! - `robots.txt` respect (fail closed on fetch errors / 401 / 403 / 5xx).
//! - Search pacing (`>= 1 req / 5 s`) and per-host pacing with `429` backoff.
//! - Egress scrubbing on outgoing queries and secret rejection on outgoing URLs.
//! - UNTRUSTED taint envelope on every search and read result.
//! - Zero JS execution, zero cookies, zero stealth/CAPTCHA bypass, zero Tor.
#![forbid(unsafe_code)]

pub mod auth;
pub mod config;
pub mod fetcher;
pub mod mcp;
pub mod pacer;
pub mod robots;
pub mod scrub;
pub mod searxng;
pub mod ssrf;
pub mod taint;

use config::Config;
use fetcher::{FetcherSettings, SafeFetcher};
use mcp::AppState;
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

    let fetcher = Arc::new(SafeFetcher::new(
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
    )?);

    Ok(Arc::new(AppState {
        auth: config.auth_token,
        searxng,
        fetcher,
        max_response_bytes: config.max_response_bytes,
        max_output_chars: config.max_output_chars,
        max_redirects: config.max_redirects,
    }))
}
