# Self-Hosted Web Tools MCP (PR 1)

Optional Streamable-HTTP MCP stack (`compose.web-tools.yaml`, profile `web-tools`), **OFF by default** (`WEB_TOOLS_ENABLED=0`).

## Components
- **`web-tools-searxng`** — unmodified, digest-pinned `searxng/searxng` (AGPL-3.0) reusing `deploy/local-search/searxng/settings.yml` (`formats: [json]`, `image_proxy: false`, `method: POST`, `public_instance: false`, `using_tor_proxy: false`, `logging: driver: "none"`).
- **`web-tools-mcp`** — thin Rust Streamable-HTTP MCP wrapper (`rs/bins/web-tools-mcp`, `POST /mcp`, `GET /healthz`) exposing:
  - `web_search` — paced `>= 1 req / 5 s`, bounded queue with retry-after, egress-scrubbed queries, HTML5-stripped titles/snippets, SSRF-filtered result URLs, UNTRUSTED taint envelope.
  - `web_read` — dial-time SSRF-pinned HTTP/1.1 + rustls HTTPS (zero TOCTOU, zero second DNS lookup), hop-by-hop redirect re-validation, `robots.txt` respect (fail closed on fetch errors / 401 / 403 / 5xx), per-host pacing + `429` backoff, content-type/size/time/char caps, HTML5 text extraction, UNTRUSTED taint envelope.
  - `web_status` — health, policy flags (`js_execution: false`, `cookies: false`, `stealth: false`, `tor: false`), queue state, caps (no URLs, queries, or secrets).

## Reconciliation with Existing `compose.local-search.yaml`
`origin/main` already provides `compose.local-search.yaml` (SearXNG + `search-egress` + Crawl4AI + `crawl-egress` + TEI reranker) for Noevia's built-in `NOEVIA_FEATURE_LOCAL_SEARCH` adapter. PR 1 leaves `compose.local-search.yaml` untouched and packages `compose.web-tools.yaml` independently so rollback is a single file/profile removal. To share the existing SearXNG behind `search-egress` in a live deployment, attach `web-tools-mcp` to `local-search-searxng` and set `WEB_TOOLS_SEARXNG_URL=http://searxng:8080`.

## Security Boundaries
- **Bearer auth:** `WEB_TOOLS_MCP_TOKEN` or `WEB_TOOLS_MCP_TOKEN_FILE` (mutually exclusive, >= 32 printable ASCII chars, never logged, SHA-256 constant-time comparison).
- **Strict startup config:** Unknown `WEB_TOOLS_*` env vars (typos) and non-strict booleans (anything other than exact `"1"`, `"0"`, `""`, or unset) exit with code `2` before binding.
- **No JS execution, no cookies, no stealth/CAPTCHA bypass, no Tor.** (JS-heavy page rendering is deferred to PR 2.)
- **Diary isolation:** Do not wire `web-tools-mcp` into any Diary-guarded Hermes profile or modify `local_model_guard.py`.
- **No published host ports:** All service communication stays on internal Docker bridges.

## Owner / L0-Only Live Steps (NOT Executed by PR 1)
1. Mint secrets outside version control:
   - `WEB_TOOLS_MCP_TOKEN="$(openssl rand -hex 32)"`
   - `WEB_TOOLS_SEARXNG_SECRET_KEY="$(openssl rand -hex 32)"`
2. Enable the profile explicitly:
   ```sh
   WEB_TOOLS_ENABLED=1 \
     docker compose -f compose.yaml -f compose.web-tools.yaml --profile web-tools up -d
   ```
3. Add the bearer-authenticated MCP server entry to `MCP_SERVERS` (keep any existing search provider until verified):
   ```env
   web-tools|http://web-tools-mcp:8091/mcp|bearer:WEB_TOOLS_MCP_TOKEN
   ```
4. Apply Docker/host egress firewall rules blocking RFC1918, CGNAT, link-local, and cloud metadata destinations from `web-tools-out` as defense-in-depth beneath the application-level dial-time SSRF guard.

## Rollback
1. Remove the `web-tools` entry from `MCP_SERVERS` and restart `web`.
2. Stop the stack:
   ```sh
   docker compose -f compose.yaml -f compose.web-tools.yaml --profile web-tools down
   ```
No changes to `compose.yaml`, `compose.local-search.yaml`, Diary profiles, or existing data are required.
