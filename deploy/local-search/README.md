# Self-Hosted Local Search Sidecar Runbook

Optional sidecar stack (`compose.local-search.yaml`, `--profile local-search`), **OFF by default** (`NOEVIA_FEATURE_LOCAL_SEARCH=false`).

## SearXNG Logging Policy
- `searxng` sets `logging: driver: "none"` in `compose.local-search.yaml` (in addition to `GRANIAN_LOG_ACCESS: "false"` and `SEARXNG_UWSGI_DISABLE_LOGGING: "true"`).
- **Why:** Even with HTTP access logs off, SearXNG's Python `searx.network.*` logger emits `WARNING` lines containing full upstream URLs (`?q=<query>`) whenever an upstream search engine returns a 4xx/5xx error. `logging: driver: "none"` prevents Docker from persisting any query string to host container logs.
- **Debugging note:** Because `driver: "none"` disables `docker logs searxng`, only override `logging.driver` to `json-file` inside a **disposable non-production** sandbox with synthetic queries, never in production.

## Configurable Isolated Crawl Subnet
- `crawl4ai` sits on the `internal: true` bridge `local-search-crawl` and resolves public domains exclusively through `crawl-egress`'s public-only UDP/53 DNS responder.
- If the default bridge subnet collides with a host route, override both `LOCAL_SEARCH_CRAWL_SUBNET` and `LOCAL_SEARCH_CRAWL_EGRESS_IP` in `.env` (must be in the same `/24`).

## Pre-Flag-On Smoke Check (Disposable Host Only)
Before flipping `NOEVIA_FEATURE_LOCAL_SEARCH=true` on any deployment, run the scripted disposable smoke check on a non-production Docker host against the built `noevia-egress-rs` image:

```bash
SEARCH_EGRESS_IMAGE="noevia-egress-rs@sha256:..." \
  deploy/tools/local-search-redirect-smoke.sh
```

The script boots throwaway `searxng`, `search-egress`, `crawl4ai:0.9.6`, and `crawl-egress` containers with ephemeral secrets, verifies SearXNG startup + `POST /search`, `CRAWL4AI_API_TOKEN` enforcement (`401`/`200`), public crawl via `crawl-egress`, and Chromium `302` redirect refusals (`403`) to loopback (`127.0.0.1`), link-local metadata, and RFC1918 targets, then tears down all throwaway containers and networks on exit.
