# Self-Hosted Web Tools MCP (PR 1)

Optional Streamable-HTTP MCP stack (`compose.web-tools.yaml`, profile `web-tools`), **OFF by default** (`WEB_TOOLS_ENABLED=0`).

## Components
- **`web-tools-searxng`** — unmodified, digest-pinned `searxng/searxng` (AGPL-3.0) reusing `deploy/local-search/searxng/settings.yml` (`formats: [json]`, `image_proxy: false`, `method: POST`, `public_instance: false`, `using_tor_proxy: false`, `logging: driver: "none"`). Attached **only** to `web-tools-internal` (`internal: true`); has **no** direct internet access.
- **`web-tools-search-egress`** — digest-pinned `noevia-egress-rs` domain-allowlisted proxy bridging `web-tools-internal` to `web-tools-out` for SearXNG's enabled search engines only (`compose.local-search.yaml` pattern).
- **`web-tools-mcp`** — thin Rust Streamable-HTTP MCP wrapper (`rs/bins/web-tools-mcp`, `POST /mcp`, `GET /healthz`, `--healthcheck`) exposing:
  - `web_search` — paced `>= 1 req / 5 s`, bounded queue with retry-after, control-char/NUL rejection, egress-scrubbed queries, sanitized titles/snippets/normalized URLs, single `framed_text` UNTRUSTED taint envelope.
  - `web_read` — dial-time SSRF-pinned HTTP/1.1 + rustls HTTPS (zero TOCTOU, single DNS lookup shared with cold `robots.txt`), blocks all IPv4-mapped IPv6 (`::ffff:0:0/96`) unconditionally to prevent dual-stack parser differentials, hop-by-hop redirect re-validation (no `https -> http` downgrade, no backslash anywhere in `Location`), `robots.txt` respect (BOM stripped, exact `User-agent` product token match, RFC 9309 unreserved `%XX` normalization, fail closed on fetch error / `401` / `403` / `5xx` / invalid UTF-8), deadline-aware per-host pacing + `429` backoff, percent-decoded and `+`-as-space form-decoded URL secret blocking (allows 40-hex commit SHAs in URL path segments; blocks 40+ hex in queries/fragments and all recognized secret shapes everywhere), full sanitization across **all** allowed MIME types (including stripping Variation Selectors `U+FE00..=U+FE0F` and `U+E0100..=U+E01EF`), single `framed_text` output bounded by `max_chars`.
  - `web_status` — health, policy flags (`js_execution: false`, `cookies: false`, `stealth: false`, `tor: false`), queue state, caps (no URLs, queries, or secrets).

## Reconciliation with Existing `compose.local-search.yaml`
`origin/main` already provides `compose.local-search.yaml` (SearXNG + `search-egress` + Crawl4AI + `crawl-egress` + TEI reranker) for Noevia's built-in `NOEVIA_FEATURE_LOCAL_SEARCH` adapter. PR 1 leaves `compose.local-search.yaml` untouched and packages `compose.web-tools.yaml` independently so rollback is a single file/profile removal. To share the existing SearXNG behind `search-egress` in a live deployment, attach `web-tools-mcp` to `local-search-searxng` and set `WEB_TOOLS_SEARXNG_URL=http://searxng:8080`.

## Security Boundaries
- **Transport validation (MCP `2025-06-18`):** Pre-body middleware checks `Host` against `WEB_TOOLS_ALLOWED_HOSTS` (`403`, rejecting missing/duplicate/trailing-dot/leading-zero-port forms), `Origin` against `WEB_TOOLS_ALLOWED_ORIGINS` (empty by default: any browser `Origin` rejected with `403`; absent `Origin` allowed only for non-browser clients), constant-time bearer auth (`401`), `Content-Type: application/json` (`415`), and `Accept` listing both `application/json` and `text/event-stream` with strict finite `0 < q <= 1` (`406`) **before** any body bytes are buffered.
- **Bounded memory & concurrency (`mem_limit: 128m`):** Outer `DefaultBodyLimit::max(1024)` pre-auth safety net, post-auth streaming cap at 64 KiB, hyper `header_read_timeout` + `max_buf_size(8192)`, body read timeout, bounded total connections (`WEB_TOOLS_MAX_CONNECTIONS`, default 64), and global + per-token `web_read`/`web_search` concurrency semaphores (`<= 4`, per-token strictly `< global` whenever `global > 1`) returning fast `429`.
- **Bearer auth:** Mounted via `WEB_TOOLS_MCP_TOKEN_FILE` (regular file only — no symlinks/FIFOs/devices, rejects group/other-writable modes, bounded read capped at `MAX_TOKEN_LEN + 16`) so the token is absent from `docker inspect` and `/proc/1/environ`. Prepare with `sudo chown root:65532 "$WEB_TOOLS_MCP_TOKEN_FILE_PATH" && sudo chmod 0440 "$WEB_TOOLS_MCP_TOKEN_FILE_PATH"`. `WEB_TOOLS_MCP_TOKEN` and `WEB_TOOLS_MCP_TOKEN_FILE` remain mutually exclusive. All `Debug` impls redact secrets.
- **Strict startup config:** Unknown `WEB_TOOLS_*` env vars (typos) and non-strict booleans exit with code `2` before binding.
- **IPv4-mapped IPv6 policy:** `ssrf.rs` rejects **all** `::ffff:0:0/96` literals and DNS answers (including mapped public IPv4 such as `::ffff:93.184.216.34`) to eliminate dual-stack allowlist/parser discrepancies.
- **No JS execution, no cookies, no stealth/CAPTCHA bypass, no Tor.** (JS-heavy page rendering is deferred to PR 2.)
- **Diary isolation:** Do not wire `web-tools-mcp` into any Diary-guarded Hermes profile or modify `local_model_guard.py`.
- **Supply-chain audit note (offline build host):** `cargo-audit` and `cargo-deny` are not installed offline on the build host. `rs/Cargo.lock` adds zero new external third-party crates for `web-tools-mcp` (only the workspace member and existing locked features). Run `cargo audit --file rs/Cargo.lock` and `cargo deny check` from an online CI runner or operator workstation **before enabling live**.
- **No published host ports:** All service communication stays on internal Docker bridges.

## Network Segmentation & Host Egress Firewall (Required Before Live Enable)
<!-- host-hygiene: allow-next-line private-ipv4 -- documented internal Docker bridge subnet default -->
`web-tools-out` is pinned to bridge name `br-webtools-out` and subnet `172.30.247.0/24` (overridable via `WEB_TOOLS_OUT_BRIDGE` / `WEB_TOOLS_OUT_SUBNET`) with `enable_ipv6: false` and `com.docker.network.bridge.enable_icc: "false"`. Outbound containers pin explicit public DNS (`1.1.1.1`, `9.9.9.9`) so Docker's embedded DNS does not forward lookups to internal LAN resolvers.

### Why Position-1 Sub-Chains Are Mandatory
Docker initializes `DOCKER-USER` with a terminal unconditional `-A DOCKER-USER -j RETURN`. Rules appended with `-A DOCKER-USER` land **after** that `RETURN` and are dead (0 packets matched). Similarly, `-A INPUT` appends after UFW/firewalld or earlier permissive `ACCEPT` rules.

Use dedicated sub-chains jumped from **position 1** of both `DOCKER-USER` (`WEB-TOOLS-EGRESS`) and `INPUT` (`WEB-TOOLS-INPUT`) for **both IPv4 and IPv6**:

```sh
#!/usr/bin/env bash
set -euo pipefail

BR="${WEB_TOOLS_OUT_BRIDGE:-br-webtools-out}"

# Complete special / private / metadata / documentation / multicast / reserved IPv4 set.
CIDRS4=(
  0.0.0.0/8
  10.0.0.0/8 # host-hygiene: allow private-ipv4 -- firewall blocklist CIDR
  100.64.0.0/10 # host-hygiene: allow cgnat-tailnet -- firewall blocklist CIDR
  100.100.100.200/32 # host-hygiene: allow cgnat-tailnet -- firewall blocklist CIDR (cloud IMDS)
  127.0.0.0/8
  169.254.0.0/16 # host-hygiene: allow link-local-ula -- firewall blocklist CIDR
  169.254.169.254/32 # host-hygiene: allow link-local-ula -- firewall blocklist CIDR (cloud IMDS)
  172.16.0.0/12 # host-hygiene: allow private-ipv4 -- firewall blocklist CIDR
  192.0.0.0/24
  192.0.2.0/24
  192.88.99.0/24
  192.168.0.0/16 # host-hygiene: allow private-ipv4 -- firewall blocklist CIDR
  198.18.0.0/15
  198.51.100.0/24
  203.0.113.0/24
  224.0.0.0/4
  240.0.0.0/4 # includes 255.255.255.255
)

# --- IPv4: atomic sub-chain reload (no empty-chain window on live reloads) ---
{
  printf '%s\n' "*filter"
  printf '%s\n' ":WEB-TOOLS-EGRESS - [0:0]"
  printf '%s\n' "-F WEB-TOOLS-EGRESS"
  printf '%s\n' "-A WEB-TOOLS-EGRESS -m conntrack --ctstate ESTABLISHED,RELATED -j RETURN"
  for CIDR in "${CIDRS4[@]}"; do
    printf -- '-A WEB-TOOLS-EGRESS -d %s -j REJECT\n' "$CIDR"
  done
  printf '%s\n' ":WEB-TOOLS-INPUT - [0:0]"
  printf '%s\n' "-F WEB-TOOLS-INPUT"
  printf '%s\n' "-A WEB-TOOLS-INPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"
  for CIDR in "${CIDRS4[@]}"; do
    printf -- '-A WEB-TOOLS-INPUT -d %s -j REJECT\n' "$CIDR"
  done
  # Default-deny any remaining container -> host traffic (gateway, LAN IPs, DNS forwarder, etc.).
  printf '%s\n' "-A WEB-TOOLS-INPUT -j REJECT"
  printf '%s\n' "COMMIT"
} | sudo iptables-restore --noflush

while sudo iptables -C DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS 2>/dev/null; do
  sudo iptables -D DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS
done
sudo iptables -I DOCKER-USER 1 -i "$BR" -j WEB-TOOLS-EGRESS

while sudo iptables -C INPUT -i "$BR" -j WEB-TOOLS-INPUT 2>/dev/null; do
  sudo iptables -D INPUT -i "$BR" -j WEB-TOOLS-INPUT
done
sudo iptables -I INPUT 1 -i "$BR" -j WEB-TOOLS-INPUT

# --- IPv6: complete special / private / mapped / tunnel / doc / multicast set ---
if command -v ip6tables >/dev/null 2>&1 && command -v ip6tables-restore >/dev/null 2>&1; then
  # host-hygiene: allow-next-line link-local-ula -- IPv6 firewall blocklist CIDRs
  CIDRS6=(
    ::/128
    ::1/128
    ::ffff:0:0/96
    ::ffff:0:0:0/96
    ::/96
    64:ff9b::/96
    64:ff9b:1::/48
    100::/64
    2001::/32
    2001:2::/48
    2001:10::/28
    2001:20::/28
    2001:db8::/32
    2002::/16
    3fff::/20
    fc00::/7 # host-hygiene: allow link-local-ula -- IPv6 ULA firewall blocklist CIDR
    fd00:ec2::254/128 # host-hygiene: allow link-local-ula -- IPv6 cloud IMDS firewall blocklist CIDR
    fe80::/10 # host-hygiene: allow link-local-ula -- IPv6 link-local firewall blocklist CIDR
    fec0::/10
    ff00::/8
  )

  # Ensure DOCKER-USER exists if Docker IPv6 is not active yet, then load sub-chains atomically.
  sudo ip6tables -N DOCKER-USER 2>/dev/null || true
  {
    printf '%s\n' "*filter"
    printf '%s\n' ":WEB-TOOLS-EGRESS - [0:0]"
    printf '%s\n' "-F WEB-TOOLS-EGRESS"
    printf '%s\n' "-A WEB-TOOLS-EGRESS -m conntrack --ctstate ESTABLISHED,RELATED -j RETURN"
    for CIDR6 in "${CIDRS6[@]}"; do
      printf -- '-A WEB-TOOLS-EGRESS -d %s -j REJECT\n' "$CIDR6"
    done
    printf '%s\n' ":WEB-TOOLS-INPUT - [0:0]"
    printf '%s\n' "-F WEB-TOOLS-INPUT"
    printf '%s\n' "-A WEB-TOOLS-INPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"
    for CIDR6 in "${CIDRS6[@]}"; do
      printf -- '-A WEB-TOOLS-INPUT -d %s -j REJECT\n' "$CIDR6"
    done
    printf '%s\n' "-A WEB-TOOLS-INPUT -j REJECT"
    printf '%s\n' "COMMIT"
  } | sudo ip6tables-restore --noflush

  while sudo ip6tables -C DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS 2>/dev/null; do
    sudo ip6tables -D DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS
  done
  sudo ip6tables -I DOCKER-USER 1 -i "$BR" -j WEB-TOOLS-EGRESS

  while sudo ip6tables -C INPUT -i "$BR" -j WEB-TOOLS-INPUT 2>/dev/null; do
    sudo ip6tables -D INPUT -i "$BR" -j WEB-TOOLS-INPUT
  done
  sudo ip6tables -I INPUT 1 -i "$BR" -j WEB-TOOLS-INPUT
fi
```

Notes:
- Using `iptables-restore --noflush` / `ip6tables-restore --noflush` replaces `WEB-TOOLS-EGRESS` and `WEB-TOOLS-INPUT` in a single atomic kernel commit (avoiding the brief empty-chain window of sequential `-F`/`-A` commands on live reloads). Still prefer applying before `up -d`; if you ever delete and re-insert the parent jump on a live host, there is a sub-millisecond window while `DOCKER-USER`/`INPUT` lack the jump rule (skip the `-D`/`-I` block when the jump is already at rule 1).
- On Linux `ip6tables`, glibc canonicalizes `::ffff:0:0/96` to `::ffff:0.0.0.0/96` in `ip6tables -S`; `verify-egress.sh` compares IPv6 CIDRs canonically so both forms match.
- Defense-in-depth note: `egress::is_private_ipv6` rejects all IPv6 space outside `2000::/3` (e.g. `5f00::/16` SRv6, `100:0:0:1::/64` Dummy). Because `web-tools-out` sets `enable_ipv6: false`, the 20-CIDR `ip6tables` list is defense-in-depth; operators wanting strict firewall parity with `is_private_ipv6` can additionally add `! -d 2000::/3 -j REJECT` in `WEB-TOOLS-EGRESS`.

### Persistence Across Reboots and Docker Restarts
Docker recreates or reorders `DOCKER-USER` on daemon startup, so one-off shell invocations do **not** survive a reboot or `systemctl restart docker`. Save the script above to a root-owned script (e.g. `/usr/local/sbin/web-tools-egress-firewall.sh`, mode `0750`) and invoke it from a systemd `oneshot` unit ordered after `docker.service` (e.g. `After=docker.service network-online.target`, `Requires=docker.service`, `RemainAfterExit=yes`, `PartOf=docker.service`), plus reload it whenever `docker.service` restarts. If you also use `iptables-persistent` / `netfilter-persistent`, still re-run the script after Docker starts so the jump rules stay at position 1 before Docker's unconditional `-j RETURN`.

### Verification Script (Read-Only)
Run the read-only verifier with a digest-pinned Alpine probe image (uses stock BusyBox `wget -T 2 -t 1 --spider` for active-`REJECT` IPv4/IPv6 probes, `getent`/`nslookup` for DNS, and `nc -z -w 5` for public HTTPS reachability) and an explicit host LAN probe IP (the script never prints `HOST_LAN_PROBE_IP` and refuses to print `PASS` if any check is skipped):

```sh
sudo \
  WEB_TOOLS_PROBE_IMAGE="docker.io/library/alpine:3.21@sha256:<verified-digest>" \
  HOST_LAN_PROBE_IP="<host-lan-ip>" \
  ./deploy/web-tools/verify-egress.sh
```

Note: `verify-egress.sh` checks `web-tools-searxng` isolation by Compose label (`com.docker.compose.service=web-tools-searxng`), so run it **after** starting the stack (or re-run it after `up -d`) so the SearXNG isolation check is not reported as `SKIP`.

## Owner / L0-Only Live Steps (NOT Executed by PR 1)
1. **Online supply-chain audit (required before live enable):** Run `cargo audit --file rs/Cargo.lock` and `cargo deny check` from an online CI runner or workstation and resolve any advisories.
2. **Mint distinct secrets outside git and synced cloud folders:**
   - Write `WEB_TOOLS_MCP_TOKEN_FILE_PATH` as a **regular file** (not a symlink) containing `openssl rand -hex 32` (`>= 32` printable ASCII chars), then run:
     ```sh
     sudo chown root:65532 "$WEB_TOOLS_MCP_TOKEN_FILE_PATH"
     sudo chmod 0440 "$WEB_TOOLS_MCP_TOKEN_FILE_PATH"
     ```
   - `WEB_TOOLS_SEARXNG_SECRET_KEY="$(openssl rand -hex 32)"`
   - `WEB_TOOLS_SEARXNG_EGRESS_TOKEN="$(openssl rand -hex 32)"`
   - `SEARCH_EGRESS_IMAGE="noevia-egress-rs@sha256:<pinned-digest>"`
3. **Apply and persist** the position-1 `WEB-TOOLS-EGRESS` and `WEB-TOOLS-INPUT` firewall rules above (IPv4 + IPv6).
4. **Enable the profile explicitly:**
   ```sh
   WEB_TOOLS_ENABLED=1 \
     docker compose -f compose.yaml -f compose.web-tools.yaml --profile web-tools up -d
   ```
5. **Run the read-only verifier** with digest-pinned `WEB_TOOLS_PROBE_IMAGE` and `HOST_LAN_PROBE_IP` and confirm `ALL EGRESS CHECKS PASSED.` (zero `FAIL`, zero `SKIP`).
6. Add the bearer-authenticated MCP server entry to `MCP_SERVERS` (keep any existing search provider until verified; non-Diary profiles only):
   ```env
   web-tools|http://web-tools-mcp:8091/mcp|bearer:WEB_TOOLS_MCP_TOKEN
   ```

## Rollback
1. Remove the `web-tools` entry from `MCP_SERVERS` and restart `web`.
2. Stop and remove the overlay stack and networks:
   ```sh
   docker compose -f compose.yaml -f compose.web-tools.yaml --profile web-tools down
   ```
3. Remove the firewall jumps and dedicated sub-chains (IPv4 and IPv6):
   ```sh
   BR="${WEB_TOOLS_OUT_BRIDGE:-br-webtools-out}"
   while sudo iptables -C DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS 2>/dev/null; do
     sudo iptables -D DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS
   done
   sudo iptables -F WEB-TOOLS-EGRESS 2>/dev/null || true
   sudo iptables -X WEB-TOOLS-EGRESS 2>/dev/null || true

   while sudo iptables -C INPUT -i "$BR" -j WEB-TOOLS-INPUT 2>/dev/null; do
     sudo iptables -D INPUT -i "$BR" -j WEB-TOOLS-INPUT
   done
   sudo iptables -F WEB-TOOLS-INPUT 2>/dev/null || true
   sudo iptables -X WEB-TOOLS-INPUT 2>/dev/null || true

   if command -v ip6tables >/dev/null 2>&1; then
     while sudo ip6tables -C DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS 2>/dev/null; do
       sudo ip6tables -D DOCKER-USER -i "$BR" -j WEB-TOOLS-EGRESS
     done
     sudo ip6tables -F WEB-TOOLS-EGRESS 2>/dev/null || true
     sudo ip6tables -X WEB-TOOLS-EGRESS 2>/dev/null || true

     while sudo ip6tables -C INPUT -i "$BR" -j WEB-TOOLS-INPUT 2>/dev/null; do
       sudo ip6tables -D INPUT -i "$BR" -j WEB-TOOLS-INPUT
     done
     sudo ip6tables -F WEB-TOOLS-INPUT 2>/dev/null || true
     sudo ip6tables -X WEB-TOOLS-INPUT 2>/dev/null || true
   fi
   ```
4. Disable/remove the systemd persistence unit if installed. No changes to `compose.yaml`, `compose.local-search.yaml`, Diary profiles, or existing data are required.


## Optional offline Crawl4AI renderer

The base Compose files keep the PR1 HTTP reader. The additional
`compose.web-tools-render.yaml` overlay mounts a separate renderer token and
Unix socket. Enable the `web-tools-render` profile and set
`WEB_TOOLS_RENDER_ENABLED=1` together. Follow the existing pre-enable
dependency audit and egress checks before starting the enabled MCP service.

1. Provision an independent random renderer bearer token. Set
   `WEB_TOOLS_RENDER_TOKEN_FILE_PATH` to the secret file with mode `0440`
   and make it readable by UID or GID 65532. The file accepts 32–512 printable
   ASCII bytes and an optional trailing newline.
2. Add `-f compose.web-tools-render.yaml` to the existing Compose invocation.
   Start `web-tools-crawl4ai` with `--profile web-tools-render` first so its
   image initializes the socket volume. The renderer is limited to two
   active jobs, 4 GiB of memory and 1 GiB of shared memory.
3. Set `WEB_TOOLS_RENDER_ENABLED=1` and recreate `web-tools-mcp` using the
   two web-tools profiles. Run `deploy/web-tools/verify-egress.sh` to verify
   the shared firewall for the MCP HTTP fetcher and the renderer's separate
   `network_mode: none` namespace. Check that a synthetic HTML shell with
   inline JavaScript returns rendered text in the usual untrusted envelope.

The MCP fetcher applies its existing DNS pinning, per-hop redirect, robots,
MIME and size checks before sending eligible HTML through the authenticated
Unix socket. Crawl4AI takes only the already-fetched HTML. Chromium can run
inline page JavaScript, while the container's network namespace blocks
all network subresources and redirects, including private IPv4,
link-local metadata and IPv4-mapped IPv6. External scripts and API calls
are therefore unavailable. Pages requiring them fall back to the HTTP
reader. The upstream general-purpose HTTP API and its hooks, stealth
options, external model calls, and other crawl modes are unavailable.

To roll back, set `WEB_TOOLS_RENDER_ENABLED=0`, recreate the MCP service,
then stop `web-tools-crawl4ai`. To remove the token and socket mounts from
MCP, recreate it again using only the base Compose files.
