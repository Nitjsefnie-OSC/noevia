#!/usr/bin/env bash
# Pre-flag-on disposable smoke test for the local-search sidecar stack.
# Runs ONLY against throwaway containers/networks (never touches production), uses ephemeral
# in-memory secrets stored only in 0600 temp env-files (never in process argv), and tears down
# every container, network, and temp file on EXIT.
#
# Usage:
#   LOCAL_SEARCH_SMOKE_DISPOSABLE=1 SEARCH_EGRESS_IMAGE=<image> \
#     deploy/tools/local-search-redirect-smoke.sh
set -euo pipefail

if [[ "${LOCAL_SEARCH_SMOKE_DISPOSABLE:-}" != "1" ]]; then
  echo "Refusing to run: set LOCAL_SEARCH_SMOKE_DISPOSABLE=1 on a disposable non-production Docker host." >&2
  exit 2
fi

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

umask 077
ENV_DIR="$(mktemp -d /tmp/l46-smoke-env.XXXXXX)"

cleanup() {
  rm -rf "${ENV_DIR}"
  for c in "${PFX}-tester" "${PFX}-searxng" "${PFX}-crawl4ai" "${PFX}-search-egress" "${PFX}-crawl-egress"; do
    docker rm -f "$c" >/dev/null 2>&1 || true
  done
  for n in "${PFX}-searxng-net" "${PFX}-crawl-net" "${PFX}-crawl-api-net" "${PFX}-out-net" "${PFX}-crawl-out-net"; do
    docker network rm "$n" >/dev/null 2>&1 || true
  done
}
trap cleanup EXIT

SEARXNG_SECRET_KEY="$(openssl rand -hex 32)"
SEARXNG_EGRESS_TOKEN="$(openssl rand -hex 24)"
CRAWL4AI_EGRESS_TOKEN="$(openssl rand -hex 24)"
CRAWL_INGRESS_TOKEN="$(openssl rand -hex 24)"
CRAWL4AI_API_TOKEN="$(openssl rand -hex 24)"

# Write 0600 env-files so no secret ever appears in docker command-line argv.
cat > "${ENV_DIR}/search-egress.env" <<ENVEOF
CODE_EGRESS_BIND=search-egress-internal
CODE_EGRESS_PORT=8042
CODE_EGRESS_STATIC_TASK=searxng
CODE_EGRESS_STATIC_TOKEN=${SEARXNG_EGRESS_TOKEN}
CODE_EGRESS_STATIC_DOMAINS=bing.com,www.bing.com,startpage.com,www.startpage.com,mojeek.com,www.mojeek.com,duckduckgo.com,html.duckduckgo.com,lite.duckduckgo.com,wikipedia.org
ENVEOF

cat > "${ENV_DIR}/crawl-egress.env" <<ENVEOF
CODE_EGRESS_BIND=crawl-egress-internal
CODE_EGRESS_PORT=8043
CODE_EGRESS_ALLOW_PUBLIC_ANY=1
CODE_EGRESS_STATIC_PUBLIC_ANY=1
CODE_EGRESS_STATIC_TASK=crawl4ai
CODE_EGRESS_STATIC_TOKEN=${CRAWL4AI_EGRESS_TOKEN}
CODE_EGRESS_DNS_BIND=crawl-egress-internal
CODE_EGRESS_DNS_PORT=53
CODE_EGRESS_INGRESS_BIND=crawl-egress-api
CODE_EGRESS_INGRESS_PORT=11235
CODE_EGRESS_INGRESS_UPSTREAM=crawl4ai:11235
CODE_EGRESS_INGRESS_TOKEN=${CRAWL_INGRESS_TOKEN}
CODE_EGRESS_INGRESS_UPSTREAM_TOKEN=${CRAWL4AI_API_TOKEN}
ENVEOF

cat > "${ENV_DIR}/searxng.env" <<ENVEOF
SEARXNG_SECRET=${SEARXNG_SECRET_KEY}
SEARXNG_BIND_ADDRESS=0.0.0.0
SEARXNG_PORT=8080
SEARXNG_PUBLIC_INSTANCE=false
GRANIAN_LOG_ACCESS=false
SEARXNG_UWSGI_DISABLE_LOGGING=true
HTTP_PROXY=http://searxng:${SEARXNG_EGRESS_TOKEN}@search-egress-internal:8042
HTTPS_PROXY=http://searxng:${SEARXNG_EGRESS_TOKEN}@search-egress-internal:8042
DO_NOT_TRACK=1
ENVEOF

cat > "${ENV_DIR}/crawl4ai.env" <<ENVEOF
CRAWL4AI_TELEMETRY=false
ANONYMIZED_TELEMETRY=false
CRAWL4AI_NO_CLOUD_NOTICE=1
DO_NOT_TRACK=1
PLAYWRIGHT_BROWSERS_PATH=${CRAWL4AI_HOME}/.cache/ms-playwright
XDG_CACHE_HOME=/tmp/cache
MAX_CONCURRENT_TASKS=4
CRAWL4AI_API_TOKEN=${CRAWL4AI_API_TOKEN}
HTTP_PROXY=http://crawl4ai:${CRAWL4AI_EGRESS_TOKEN}@crawl-egress-internal:8043
HTTPS_PROXY=http://crawl4ai:${CRAWL4AI_EGRESS_TOKEN}@crawl-egress-internal:8043
ENVEOF

cat > "${ENV_DIR}/tester.env" <<ENVEOF
CRAWL_INGRESS_TOKEN=${CRAWL_INGRESS_TOKEN}
ENVEOF
chmod 0600 "${ENV_DIR}"/*.env

docker network create --driver bridge --internal "${PFX}-searxng-net" >/dev/null
docker network create --driver bridge --internal --subnet "${SUBNET}" "${PFX}-crawl-net" >/dev/null
docker network create --driver bridge --internal "${PFX}-crawl-api-net" >/dev/null
docker network create --driver bridge "${PFX}-out-net" >/dev/null
docker network create --driver bridge "${PFX}-crawl-out-net" >/dev/null

docker create --name "${PFX}-search-egress" \
  --read-only --user 65532:65532 --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 128m --memory-swap 128m --cpus 0.5 --pids-limit 64 \
  --network "${PFX}-searxng-net" --network-alias search-egress-internal \
  --env-file "${ENV_DIR}/search-egress.env" \
  "${EGRESS_IMG}" >/dev/null
docker network connect "${PFX}-out-net" "${PFX}-search-egress"
docker start "${PFX}-search-egress" >/dev/null

docker create --name "${PFX}-crawl-egress" \
  --read-only --user 65532:65532 --cap-drop ALL --security-opt no-new-privileges:true \
  --sysctl net.ipv4.ip_unprivileged_port_start=53 \
  --memory 128m --memory-swap 128m --cpus 0.5 --pids-limit 64 \
  --network "${PFX}-crawl-net" --ip "${EGRESS_IP}" --network-alias crawl-egress-internal \
  --env-file "${ENV_DIR}/crawl-egress.env" \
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
  --env-file "${ENV_DIR}/searxng.env" \
  "${SEARXNG_IMG}" >/dev/null

docker run -d --name "${PFX}-crawl4ai" \
  --read-only --user 999:999 --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 1536m --memory-swap 1536m --cpus 1.5 --pids-limit 256 --shm-size 256m \
  --tmpfs /tmp:size=256m,noexec,nosuid \
  --tmpfs /var/lib/redis:size=64m,noexec,nosuid,uid=999,gid=999 \
  --tmpfs "${CRAWL4AI_HOME}/.crawl4ai:size=64m,noexec,nosuid,uid=999,gid=999" \
  --tmpfs "${CRAWL4AI_HOME}/.gunicorn:size=8m,noexec,nosuid,uid=999,gid=999" \
  --network "${PFX}-crawl-net" --network-alias crawl4ai \
  --dns "${EGRESS_IP}" \
  --env-file "${ENV_DIR}/crawl4ai.env" \
  "${CRAWL4AI_IMG}" >/dev/null

python3 -c 'import time; time.sleep(10)'

# 1. Verify SearXNG started cleanly with committed /var/cache/searxng ownership (capture logs first
#    to avoid SIGPIPE 141 when combining grep -q with set -o pipefail).
searxng_logs="$(docker logs "${PFX}-searxng" 2>&1 || true)"
if grep -Fq 'is not owned by "searxng:searxng"' <<<"${searxng_logs}"; then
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
#    (Run while crawl4ai browser pool is idle so the container stays comfortably inside --pids-limit 256.)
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

# 4. Verify POST /crawl through crawl-egress ingress -> crawl4ai own pooled browser path:
#    - public page succeeds;
#    - direct loopback, link-local metadata, and loopback-resolving DNS seeds are refused (400);
#    - live pooled Chromium processes spawned by POST /crawl carry --proxy-server=http://127.0.0.1:<port>
#      and --proxy-bypass-list=<-loopback>, and that live browser proxy refuses loopback/metadata/RFC1918 (403).
docker run --rm --name "${PFX}-tester" \
  --network "${PFX}-crawl-api-net" \
  --env-file "${ENV_DIR}/tester.env" \
  "${CRAWL4AI_IMG}" python3 -c '
import json, os, urllib.request, urllib.error

ing_tok = os.environ["CRAWL_INGRESS_TOKEN"]
hdrs = {"Content-Type": "application/json", "x-noevia-crawl-ingress-token": ing_tok}

def post_crawl(url):
    payload = json.dumps({
        "urls": [url],
        "browser_config": {"user_agent": "Mozilla/5.0 (compatible; PrivateSearchClient/1.0)", "text_mode": True, "java_script_enabled": False},
        "crawler_config": {"cache_mode": "bypass", "word_count_threshold": 1, "page_timeout": 15000},
    }).encode()
    req = urllib.request.Request("http://crawl-egress-api:11235/crawl", data=payload, headers=hdrs, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")

# 4a. Public page crawls cleanly through crawl-egress ingress -> crawl4ai -> crawl-egress proxy
st, body = post_crawl("https://example.com/")
assert st == 200 and json.loads(body)["results"][0].get("success") is True, f"public crawl failed: {st} {body[:200]}"

# 4b. Direct loopback, link-local metadata, and loopback-resolving DNS seeds rejected (400 URL blocked)
for bad in [
    "http://127.0.0.1:11235/health",
    "http://169.254.169.254/latest/meta-data/", # host-hygiene: allow link-local-ula -- SSRF smoke vector
    "http://127.0.0.1.nip.io:11235/health",
]:
    st, body = post_crawl(bad)
    assert st == 400, f"expected 400 for {bad}, got {st}: {body[:200]}"
    assert "\"status\":\"ok\"" not in body and "\"version\":" not in body, f"loopback health leaked for {bad}"

print("PASS: POST /crawl via crawl-egress ingress allowed public crawl and blocked loopback/metadata/DNS seeds (400)")
'

# 4c. Verify crawl4ai own pooled Chromium browser enforces --proxy-bypass-list=<-loopback> and blocks
#     redirect hops to loopback/metadata/RFC1918 (403) through its live browser proxy.
docker exec "${PFX}-crawl4ai" python3 -c '
import glob, os, re, urllib.request, urllib.error

browser_procs = 0
proxies = set()
for p in glob.glob("/proc/[0-9]*/cmdline"):
    try:
        args = open(p, "rb").read().decode("utf-8", "replace").split("\x00")
    except OSError:
        continue
    if not args or not args[0]:
        continue
    if os.path.basename(args[0]) != "chrome-headless-shell":
        continue
    if any(a.startswith("--type=") for a in args[1:]):
        continue
    browser_procs += 1
    assert "--proxy-bypass-list=<-loopback>" in args, f"pooled browser {p} missing --proxy-bypass-list=<-loopback>"
    px_matches = [m.group(1) for a in args for m in [re.match(r"^--proxy-server=(http://127\.0\.0\.1:\d+)$", a)] if m]
    assert px_matches, f"pooled browser {p} missing --proxy-server=http://127.0.0.1:<port>"
    proxies.update(px_matches)

assert browser_procs > 0 and proxies, f"no pooled crawl4ai browser processes found (count={browser_procs})"
for px in sorted(proxies):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({"http": px, "https": px}))
    for target in [
        "http://127.0.0.1:11235/health",
        "http://169.254.169.254/latest/meta-data/", # host-hygiene: allow link-local-ula -- SSRF smoke vector
        "http://10.0.0.1/", # host-hygiene: allow private-ipv4 -- SSRF smoke vector
    ]:
        try:
            with opener.open(target, timeout=5) as r:
                raise AssertionError(f"pooled browser proxy {px} unexpectedly allowed {target}: HTTP {r.status}")
        except urllib.error.HTTPError as e:
            assert e.code == 403, f"expected 403 from pooled browser proxy {px} for {target}, got {e.code}"
print(f"PASS: crawl4ai pooled browser ({browser_procs} proc(s)) enforces --proxy-bypass-list=<-loopback> and blocks loopback/metadata/RFC1918 (403)")
'
