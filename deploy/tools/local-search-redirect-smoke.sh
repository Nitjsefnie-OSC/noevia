#!/usr/bin/env bash
# Pre-flag-on disposable smoke test for the local-search sidecar stack.
# Runs ONLY against throwaway containers/networks (never touches production), using ephemeral
# in-memory secrets, and tears down every resource on EXIT.
#
# Usage:
#   SEARCH_EGRESS_IMAGE=<local-or-pinned-egress-image> deploy/tools/local-search-redirect-smoke.sh
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
COMPOSE_FILE="${REPO_ROOT}/compose.local-search.yaml"
SETTINGS_FILE="${REPO_ROOT}/deploy/local-search/searxng/settings.yml"

EGRESS_IMG="${SEARCH_EGRESS_IMAGE:?Set SEARCH_EGRESS_IMAGE to the built egress-proxy image to test}"
SEARXNG_IMG="$(awk '/image:.*searxng\/searxng/{print $2; exit}' "${COMPOSE_FILE}")"
CRAWL4AI_IMG="$(awk '/image:.*unclecode\/crawl4ai/{print $2; exit}' "${COMPOSE_FILE}")"
SEARXNG_CACHE_TMPFS="$(awk '/\/var\/cache\/searxng:/{print $2; exit}' "${COMPOSE_FILE}")"
CRAWL4AI_HOME="/home/appuser" # host-hygiene: allow home-path -- crawl4ai container image appuser home

PFX="l46smoke-$$"
SUBNET="${LOCAL_SEARCH_SMOKE_SUBNET:-172.30.251.0/24}"     # host-hygiene: allow private-ipv4 -- disposable test bridge
EGRESS_IP="${LOCAL_SEARCH_SMOKE_EGRESS_IP:-172.30.251.2}"  # host-hygiene: allow private-ipv4 -- disposable test bridge

SEARXNG_SECRET_KEY="$(openssl rand -hex 32)"
SEARXNG_EGRESS_TOKEN="$(openssl rand -hex 24)"
CRAWL4AI_EGRESS_TOKEN="$(openssl rand -hex 24)"
CRAWL_INGRESS_TOKEN="$(openssl rand -hex 24)"
CRAWL4AI_API_TOKEN="$(openssl rand -hex 24)"

cleanup() {
  for c in "${PFX}-searxng" "${PFX}-crawl4ai" "${PFX}-search-egress" "${PFX}-crawl-egress"; do
    docker rm -f "$c" >/dev/null 2>&1 || true
  done
  for n in "${PFX}-searxng-net" "${PFX}-crawl-net" "${PFX}-crawl-api-net" "${PFX}-out-net" "${PFX}-crawl-out-net"; do
    docker network rm "$n" >/dev/null 2>&1 || true
  done
}
trap cleanup EXIT

docker network create --driver bridge --internal "${PFX}-searxng-net" >/dev/null
docker network create --driver bridge --internal --subnet "${SUBNET}" "${PFX}-crawl-net" >/dev/null
docker network create --driver bridge --internal "${PFX}-crawl-api-net" >/dev/null
docker network create --driver bridge "${PFX}-out-net" >/dev/null
docker network create --driver bridge "${PFX}-crawl-out-net" >/dev/null

docker create --name "${PFX}-search-egress" \
  --read-only --user 65532:65532 --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 128m --memory-swap 128m --cpus 0.5 --pids-limit 64 \
  --network "${PFX}-searxng-net" --network-alias search-egress-internal \
  -e CODE_EGRESS_BIND=search-egress-internal \
  -e CODE_EGRESS_PORT=8042 \
  -e CODE_EGRESS_STATIC_TASK=searxng \
  -e CODE_EGRESS_STATIC_TOKEN="${SEARXNG_EGRESS_TOKEN}" \
  -e CODE_EGRESS_STATIC_DOMAINS="bing.com,www.bing.com,startpage.com,www.startpage.com,mojeek.com,www.mojeek.com,duckduckgo.com,html.duckduckgo.com,lite.duckduckgo.com,wikipedia.org" \
  "${EGRESS_IMG}" >/dev/null
docker network connect "${PFX}-out-net" "${PFX}-search-egress"
docker start "${PFX}-search-egress" >/dev/null

docker create --name "${PFX}-crawl-egress" \
  --read-only --user 65532:65532 --cap-drop ALL --security-opt no-new-privileges:true \
  --sysctl net.ipv4.ip_unprivileged_port_start=53 \
  --memory 128m --memory-swap 128m --cpus 0.5 --pids-limit 64 \
  --network "${PFX}-crawl-net" --ip "${EGRESS_IP}" --network-alias crawl-egress-internal \
  -e CODE_EGRESS_BIND=crawl-egress-internal \
  -e CODE_EGRESS_PORT=8043 \
  -e CODE_EGRESS_ALLOW_PUBLIC_ANY=1 \
  -e CODE_EGRESS_STATIC_PUBLIC_ANY=1 \
  -e CODE_EGRESS_STATIC_TASK=crawl4ai \
  -e CODE_EGRESS_STATIC_TOKEN="${CRAWL4AI_EGRESS_TOKEN}" \
  -e CODE_EGRESS_DNS_BIND=crawl-egress-internal \
  -e CODE_EGRESS_DNS_PORT=53 \
  -e CODE_EGRESS_INGRESS_BIND=crawl-egress-api \
  -e CODE_EGRESS_INGRESS_PORT=11235 \
  -e CODE_EGRESS_INGRESS_UPSTREAM=crawl4ai:11235 \
  -e CODE_EGRESS_INGRESS_TOKEN="${CRAWL_INGRESS_TOKEN}" \
  -e CODE_EGRESS_INGRESS_UPSTREAM_TOKEN="${CRAWL4AI_API_TOKEN}" \
  "${EGRESS_IMG}" >/dev/null
docker network connect --alias crawl-egress-api "${PFX}-crawl-api-net" "${PFX}-crawl-egress"
docker network connect "${PFX}-crawl-out-net" "${PFX}-crawl-egress"
docker start "${PFX}-crawl-egress" >/dev/null

docker run -d --name "${PFX}-searxng" \
  --read-only --user 977:977 --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 512m --memory-swap 512m --cpus 1.0 --pids-limit 128 \
  --tmpfs /tmp:size=64m,noexec,nosuid \
  --tmpfs "${SEARXNG_CACHE_TMPFS}" \
  --network "${PFX}-searxng-net" --network-alias searxng \
  -v "${SETTINGS_FILE}:/etc/searxng/settings.yml:ro" \
  -e SEARXNG_SECRET="${SEARXNG_SECRET_KEY}" \
  -e SEARXNG_BIND_ADDRESS=0.0.0.0 \
  -e SEARXNG_PORT=8080 \
  -e SEARXNG_PUBLIC_INSTANCE=false \
  -e GRANIAN_LOG_ACCESS=false \
  -e SEARXNG_UWSGI_DISABLE_LOGGING=true \
  -e HTTP_PROXY="http://searxng:${SEARXNG_EGRESS_TOKEN}@search-egress-internal:8042" \
  -e HTTPS_PROXY="http://searxng:${SEARXNG_EGRESS_TOKEN}@search-egress-internal:8042" \
  -e DO_NOT_TRACK=1 \
  "${SEARXNG_IMG}" >/dev/null

docker run -d --name "${PFX}-crawl4ai" \
  --read-only --user 999:999 --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 1536m --memory-swap 1536m --cpus 1.5 --pids-limit 256 --shm-size 256m \
  --tmpfs /tmp:size=256m,noexec,nosuid \
  --tmpfs /var/lib/redis:size=64m,noexec,nosuid,uid=999,gid=999 \
  --tmpfs ${CRAWL4AI_HOME}/.crawl4ai:size=64m,noexec,nosuid,uid=999,gid=999 \
  --tmpfs ${CRAWL4AI_HOME}/.gunicorn:size=8m,noexec,nosuid,uid=999,gid=999 \
  --network "${PFX}-crawl-net" --network-alias crawl4ai \
  --dns "${EGRESS_IP}" \
  -e CRAWL4AI_TELEMETRY=false \
  -e ANONYMIZED_TELEMETRY=false \
  -e CRAWL4AI_NO_CLOUD_NOTICE=1 \
  -e DO_NOT_TRACK=1 \
  -e PLAYWRIGHT_BROWSERS_PATH=${CRAWL4AI_HOME}/.cache/ms-playwright \
  -e XDG_CACHE_HOME=/tmp/cache \
  -e MAX_CONCURRENT_TASKS=4 \
  -e CRAWL4AI_API_TOKEN="${CRAWL4AI_API_TOKEN}" \
  -e HTTP_PROXY="http://crawl4ai:${CRAWL4AI_EGRESS_TOKEN}@crawl-egress-internal:8043" \
  -e HTTPS_PROXY="http://crawl4ai:${CRAWL4AI_EGRESS_TOKEN}@crawl-egress-internal:8043" \
  "${CRAWL4AI_IMG}" >/dev/null

python3 -c 'import time; time.sleep(10)'

# 1. Verify SearXNG started cleanly with committed /var/cache/searxng ownership (no ownership warning)
if docker logs "${PFX}-searxng" 2>&1 | grep -q 'is not owned by "searxng:searxng"'; then
  echo "FAIL: SearXNG reported /var/cache/searxng ownership warning" >&2
  exit 1
fi
docker exec "${PFX}-searxng" /usr/local/searxng/.venv/bin/python3 -c '
import json, urllib.request, urllib.parse
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
body = urllib.parse.urlencode({"q": "rust programming language", "format": "json"}).encode()
req = urllib.request.Request("http://127.0.0.1:8080/search", data=body, headers={"Content-Type": "application/x-www-form-urlencoded"}, method="POST")
with opener.open(req, timeout=15) as r:
    assert r.status == 200
    data = json.loads(r.read().decode())
    assert len(data.get("results", [])) > 0, "expected SearXNG results"
print("PASS: SearXNG POST /search returned", len(data["results"]), "results with clean tmpfs ownership")
'

# 2. Verify CRAWL4AI_API_TOKEN enforcement (401 without/wrong token, 200 with valid token)
docker exec "${PFX}-crawl4ai" python3 -c '
import os, urllib.request, urllib.error
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
def call(hdrs):
    req = urllib.request.Request("http://127.0.0.1:11235/crawl", data=b"{\"urls\":[\"https://example.com/\"]}", headers={"Content-Type": "application/json", **hdrs}, method="POST")
    try:
        with opener.open(req, timeout=20) as r:
            return r.status
    except urllib.error.HTTPError as e:
        return e.code
assert call({}) == 401, "missing token must 401"
assert call({"Authorization": "Bearer invalid-token"}) == 401, "wrong token must 401"
assert call({"Authorization": "Bearer " + os.environ["CRAWL4AI_API_TOKEN"]}) == 200, "valid token must 200"
print("PASS: CRAWL4AI_API_TOKEN enforced (401/401/200)")
'

# 3. Verify Chromium 302 redirects to loopback, link-local metadata, and RFC1918 are refused (403) via crawl-egress
docker exec "${PFX}-crawl4ai" python3 -c '
import asyncio, os
from urllib.parse import urlsplit
from playwright.async_api import async_playwright

async def main():
    sp = urlsplit(os.environ["HTTP_PROXY"])
    async with async_playwright() as p:
        b = await p.chromium.launch(
            headless=True,
            args=["--no-sandbox", "--disable-dev-shm-usage", "--disable-gpu"],
            proxy={"server": f"http://{sp.hostname}:{sp.port}", "username": sp.username, "password": sp.password},
        )
        ctx = await b.new_context(java_script_enabled=False)
        for target in [
            "http://127.0.0.1:11235/health",
            "http://127.0.0.1/",
            "http://169.254.169.254/latest/meta-data/", # host-hygiene: allow link-local-ula -- SSRF smoke vector
            "http://10.0.0.1/", # host-hygiene: allow private-ipv4 -- SSRF smoke vector
        ]:
            page = await ctx.new_page()
            def make_redir(dest):
                async def _h(route):
                    await route.fulfill(status=302, headers={"Location": dest}, body="")
                return _h
            await page.route("https://example.com/smoke-redir", make_redir(target))
            resp = await page.goto("https://example.com/smoke-redir", timeout=10000)
            assert resp is not None and resp.status == 403, f"expected 403 for 302 -> {target}, got {resp.status if resp else None}"
            await page.close()
        await b.close()
    print("PASS: Chromium 302 redirects to loopback, metadata, and RFC1918 refused (403) via crawl-egress")

asyncio.run(main())
'
