# Self-Hosted Web Tools MCP (PR 1)

Optional Streamable-HTTP MCP stack (`compose.web-tools.yaml`, profile `web-tools`), **OFF by default** (`WEB_TOOLS_ENABLED=0`).

## Components
- **`web-tools-searxng`** — unmodified, digest-pinned `searxng/searxng` (AGPL-3.0) reusing `deploy/local-search/searxng/settings.yml` (`formats: [json]`, `image_proxy: false`, `method: POST`, `public_instance: false`, `using_tor_proxy: false`, `logging: driver: "none"`). Attached **only** to `web-tools-internal` (`internal: true`); has **no** direct internet access.
- **`web-tools-search-egress`** — digest-pinned `noevia-egress-rs` domain-allowlisted proxy bridging `web-tools-internal` to `web-tools-out` for SearXNG's enabled search engines only (`compose.local-search.yaml` pattern).
- **`web-tools-mcp`** — thin Rust Streamable-HTTP MCP wrapper (`rs/bins/web-tools-mcp`, `POST /mcp`, `GET /healthz`, `--healthcheck`) exposing:
  - `web_search` — paced `>= 1 req / 5 s`, bounded queue with retry-after, control-char/NUL rejection, egress-scrubbed queries, sanitized titles/snippets/normalized URLs, single `framed_text` UNTRUSTED taint envelope.
  - `web_read` — dial-time SSRF-pinned HTTP/1.1 + rustls HTTPS (zero TOCTOU, single DNS lookup shared with cold `robots.txt`), hop-by-hop redirect re-validation (no `https -> http` downgrade, no backslash anywhere in `Location`), `robots.txt` respect (BOM stripped, exact `User-agent` product token match, RFC 9309 unreserved `%XX` normalization, fail closed on fetch error / `401` / `403` / `5xx` / invalid UTF-8), deadline-aware per-host pacing + `429` backoff, percent-decoded URL secret blocking (allows 40-hex commit SHAs in URL path segments; blocks 40+ hex in queries/fragments and all recognized secret shapes everywhere), full sanitization across **all** allowed MIME types, single `framed_text` output bounded by `max_chars`.
  - `web_status` — health, policy flags (`js_execution: false`, `cookies: false`, `stealth: false`, `tor: false`), queue state, caps (no URLs, queries, or secrets).

## Reconciliation with Existing `compose.local-search.yaml`
`origin/main` already provides `compose.local-search.yaml` (SearXNG + `search-egress` + Crawl4AI + `crawl-egress` + TEI reranker) for Noevia's built-in `NOEVIA_FEATURE_LOCAL_SEARCH` adapter. PR 1 leaves `compose.local-search.yaml` untouched and packages `compose.web-tools.yaml` independently so rollback is a single file/profile removal. To share the existing SearXNG behind `search-egress` in a live deployment, attach `web-tools-mcp` to `local-search-searxng` and set `WEB_TOOLS_SEARXNG_URL=http://searxng:8080`.

## Security Boundaries
- **Transport validation (MCP `2025-06-18`):** Pre-body middleware checks `Host` against `WEB_TOOLS_ALLOWED_HOSTS` (`403`), `Origin` against `WEB_TOOLS_ALLOWED_ORIGINS` (empty by default: any browser `Origin` rejected with `403`; absent `Origin` allowed only for non-browser clients), constant-time bearer auth (`401`), `Content-Type: application/json` (`415`), and `Accept` listing both `application/json` and `text/event-stream` (`406`) **before** any body bytes are buffered.
- **Bounded memory & concurrency (`mem_limit: 128m`):** Outer `DefaultBodyLimit::max(1024)` pre-auth safety net, post-auth streaming cap at 64 KiB, hyper `header_read_timeout` + `max_buf_size(8192)`, body read timeout, bounded total connections (`WEB_TOOLS_MAX_CONNECTIONS`, default 64), and global + per-token `web_read`/`web_search` concurrency semaphores (`<= 4`) returning fast `429`.
- **Bearer auth:** Mounted via `WEB_TOOLS_MCP_TOKEN_FILE` (`0440`, bounded read capped at `MAX_TOKEN_LEN + 16`) so the token is absent from `docker inspect` and `/proc/1/environ`. `WEB_TOOLS_MCP_TOKEN` and `WEB_TOOLS_MCP_TOKEN_FILE` remain mutually exclusive. All `Debug` impls redact secrets.
- **Strict startup config:** Unknown `WEB_TOOLS_*` env vars (typos) and non-strict booleans exit with code `2` before binding.
- **No JS execution, no cookies, no stealth/CAPTCHA bypass, no Tor.** (JS-heavy page rendering is deferred to PR 2.)
- **Diary isolation:** Do not wire `web-tools-mcp` into any Diary-guarded Hermes profile or modify `local_model_guard.py`.
- **Supply-chain audit note (offline build host):** `cargo-audit` and `cargo-deny` are not installed offline on the build host. `rs/Cargo.lock` adds zero new external third-party crates for `web-tools-mcp` (only the workspace member and existing locked features). Run `cargo audit` and `cargo deny check` from an online CI runner or operator workstation prior to production enable.
- **No published host ports:** All service communication stays on internal Docker bridges.

## Network Segmentation & Host Egress Firewall (Required Before Live Enable)
<!-- host-hygiene: allow-next-line private-ipv4 -- documented internal Docker bridge subnet default -->
`web-tools-out` is pinned to bridge name `br-webtools-out` and subnet `172.30.247.0/24` (overridable via `WEB_TOOLS_OUT_BRIDGE` / `WEB_TOOLS_OUT_SUBNET`) with `enable_ipv6: false` and `com.docker.network.bridge.enable_icc: "false"`. Outbound containers pin explicit public DNS (`1.1.1.1`, `9.9.9.9`) so Docker's embedded DNS does not forward lookups to internal LAN resolvers.

Apply host firewall rules covering **both** `DOCKER-USER` (forwarded container traffic) **and** `INPUT` (container traffic targeting host services or the Docker gateway IP) before enabling:

```sh
BR="${WEB_TOOLS_OUT_BRIDGE:-br-webtools-out}"
SUBNET="${WEB_TOOLS_OUT_SUBNET:-172.30.247.0/24}" # host-hygiene: allow private-ipv4 -- documented internal Docker bridge subnet default

# Allow established return traffic.
sudo iptables -I DOCKER-USER 1 -i "$BR" -m conntrack --ctstate ESTABLISHED,RELATED -j RETURN
sudo iptables -I INPUT 1 -i "$BR" -s "$SUBNET" -m conntrack --ctstate ESTABLISHED,RELATED -j RETURN

# Block ALL special/private/metadata IPv4 ranges from leaving br-webtools-out
# (forwarded traffic via DOCKER-USER AND host-bound traffic via INPUT).
CIDRS=(
  0.0.0.0/8
  10.0.0.0/8 # host-hygiene: allow private-ipv4 -- firewall blocklist CIDR
  100.64.0.0/10 # host-hygiene: allow cgnat-tailnet -- firewall blocklist CIDR
  100.100.100.200/32 # host-hygiene: allow cgnat-tailnet -- firewall blocklist CIDR (cloud IMDS)
  127.0.0.0/8
  169.254.0.0/16 # host-hygiene: allow link-local-ula -- firewall blocklist CIDR
  169.254.169.254/32 # host-hygiene: allow link-local-ula -- firewall blocklist CIDR (cloud IMDS)
  172.16.0.0/12 # host-hygiene: allow private-ipv4 -- firewall blocklist CIDR
  192.0.0.0/24
  192.168.0.0/16 # host-hygiene: allow private-ipv4 -- firewall blocklist CIDR
  198.18.0.0/15
  224.0.0.0/4
  240.0.0.0/4
)
for CIDR in "${CIDRS[@]}"; do
  sudo iptables -A DOCKER-USER -i "$BR" -d "$CIDR" -j REJECT
  sudo iptables -A INPUT -i "$BR" -s "$SUBNET" -d "$CIDR" -j REJECT
done

# Block container -> host DNS forwarding/probing on the gateway or private resolvers.
# Containers must use the pinned public DNS resolvers (UDP/TCP 53).
sudo iptables -A INPUT -i "$BR" -s "$SUBNET" -j REJECT

# If IPv6 is ever enabled on the host bridge, block all non-public IPv6 ranges too.
if command -v ip6tables >/dev/null 2>&1; then
  # host-hygiene: allow-next-line link-local-ula -- IPv6 firewall blocklist CIDRs
  for CIDR6 in ::1/128 fc00::/7 fe80::/10 fd00:ec2::254/128 ::ffff:0:0/96 64:ff9b::/96 2002::/16 2001::/32; do
    sudo ip6tables -A DOCKER-USER -i "$BR" -d "$CIDR6" -j REJECT || true
    sudo ip6tables -A INPUT -i "$BR" -d "$CIDR6" -j REJECT || true
  done
fi
```

Run the read-only verification script before starting the profile live:
```sh
./deploy/web-tools/verify-egress.sh
```

## Owner / L0-Only Live Steps (NOT Executed by PR 1)
1. Mint secrets outside version control:
   - Write `WEB_TOOLS_MCP_TOKEN_FILE_PATH` (`>= 32` printable ASCII chars, mode `0440`).
   - `WEB_TOOLS_SEARXNG_SECRET_KEY="$(openssl rand -hex 32)"`
   - `WEB_TOOLS_SEARXNG_EGRESS_TOKEN="$(openssl rand -hex 32)"`
   - `SEARCH_EGRESS_IMAGE="noevia-egress-rs@sha256:<pinned-digest>"`
2. Apply the `DOCKER-USER` + `INPUT` firewall rules above and run `./deploy/web-tools/verify-egress.sh`.
3. Enable the profile explicitly:
   ```sh
   WEB_TOOLS_ENABLED=1 \
     docker compose -f compose.yaml -f compose.web-tools.yaml --profile web-tools up -d
   ```
4. Add the bearer-authenticated MCP server entry to `MCP_SERVERS` (keep any existing search provider until verified):
   ```env
   web-tools|http://web-tools-mcp:8091/mcp|bearer:WEB_TOOLS_MCP_TOKEN
   ```

## Rollback
1. Remove the `web-tools` entry from `MCP_SERVERS` and restart `web`.
2. Stop the stack:
   ```sh
   docker compose -f compose.yaml -f compose.web-tools.yaml --profile web-tools down
   ```
No changes to `compose.yaml`, `compose.local-search.yaml`, Diary profiles, or existing data are required.
