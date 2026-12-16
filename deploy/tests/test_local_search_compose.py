import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPOSE = ROOT / "compose.local-search.yaml"
SETTINGS = ROOT / "deploy" / "local-search" / "searxng" / "settings.yml"
LIMITER = ROOT / "deploy" / "local-search" / "searxng" / "limiter.toml"
EXAMPLE_GRANTS = ROOT / "deploy" / "local-search" / "egress-grants.example.json"


def _service_block(text: str, name: str) -> str:
    pattern = rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  [a-zA-Z0-9_-]+:\n|^networks:|\Z)"
    m = re.search(pattern, text)
    if not m:
        raise AssertionError(f"service {name!r} not found in {COMPOSE}")
    return m.group(1)


class LocalSearchComposeTests(unittest.TestCase):
    def setUp(self):
        self.compose_text = COMPOSE.read_text(encoding="utf-8")
        self.settings_text = SETTINGS.read_text(encoding="utf-8")
        self.example_grants = json.loads(EXAMPLE_GRANTS.read_text(encoding="utf-8"))

    def test_all_sidecars_are_profile_gated_non_root_hardened_and_unpublished(self):
        for svc in ("searxng", "crawl4ai", "search-rerank", "search-egress", "crawl-egress"):
            block = _service_block(self.compose_text, svc)
            self.assertRegex(block, r"profiles:\s*\[local-search\]", svc)
            self.assertRegex(block, r"read_only:\s*true", svc)
            self.assertRegex(block, r'user:\s*"[1-9]\d*:[1-9]\d*"', f"{svc} must run non-root")
            self.assertRegex(block, r"cap_drop:\s*\[ALL\]", svc)
            self.assertIn("no-new-privileges:true", block, svc)
            self.assertIn("mem_limit:", block, svc)
            self.assertIn("pids_limit:", block, svc)
            self.assertNotIn("ports:", block, f"{svc} must not publish host ports")

    def test_third_party_and_egress_images_are_pinned(self):
        digest_re = re.compile(r"image:\s*\S+@sha256:[0-9a-f]{64}\b")
        for svc in ("searxng", "crawl4ai", "search-rerank"):
            block = _service_block(self.compose_text, svc)
            self.assertRegex(block, digest_re, f"{svc} must pin an @sha256 digest")
        for svc in ("search-egress", "crawl-egress"):
            block = _service_block(self.compose_text, svc)
            self.assertNotIn(":latest", block, f"{svc} must not default to :latest")
            self.assertIn("${SEARCH_EGRESS_IMAGE:?", block, f"{svc} must require digest-pinned SEARCH_EGRESS_IMAGE")

    def test_crawl4ai_isolated_on_dedicated_bridge_with_crawl_egress_only(self):
        crawl = _service_block(self.compose_text, "crawl4ai")
        self.assertIn("local-search-crawl", crawl)
        self.assertNotIn("local-search-searxng", crawl)
        self.assertNotIn("local-search-rerank", crawl)
        self.assertNotIn("local-search-crawl-api", crawl)
        self.assertNotIn("local-search-out", crawl)
        self.assertNotIn("local-search-crawl-out", crawl)
        self.assertNotRegex(
            crawl,
            r"(?im)^\s*(?:-\s*)?no_proxy\s*[:=]",
            "crawl4ai must not bypass proxy for internal names (any casing)",
        )
        http_proxies = re.findall(r"(?im)^\s*(?:-\s*)?http_proxy\s*[:=]\s*(.+)$", crawl)
        https_proxies = re.findall(r"(?im)^\s*(?:-\s*)?https_proxy\s*[:=]\s*(.+)$", crawl)
        self.assertTrue(http_proxies, "crawl4ai must set HTTP_PROXY")
        self.assertTrue(https_proxies, "crawl4ai must set HTTPS_PROXY")
        for val in http_proxies + https_proxies:
            self.assertIn("@crawl-egress-internal:8043", val)

        for peer in ("web", "searxng", "search-rerank", "search-egress"):
            block = _service_block(self.compose_text, peer)
            self.assertNotRegex(block, r"(?m)^\s+- local-search-crawl\s*$", f"{peer} must not join local-search-crawl")

        crawl_egress = _service_block(self.compose_text, "crawl-egress")
        self.assertIn("local-search-crawl:", crawl_egress)
        self.assertIn("local-search-crawl-api:", crawl_egress)
        self.assertIn("local-search-crawl-out:", crawl_egress)
        self.assertIn('CODE_EGRESS_BIND: "crawl-egress-internal"', crawl_egress)
        self.assertIn('CODE_EGRESS_ALLOW_PUBLIC_ANY: "1"', crawl_egress)
        self.assertIn('CODE_EGRESS_STATIC_PUBLIC_ANY: "1"', crawl_egress)
        self.assertIn('CODE_EGRESS_INGRESS_BIND: "crawl-egress-api"', crawl_egress)
        self.assertNotIn("0.0.0.0", crawl_egress)
        self.assertIn("${CRAWL_INGRESS_TOKEN:?", crawl_egress)
        self.assertIn("${CRAWL4AI_API_TOKEN:?", crawl_egress)
        self.assertIn("${CRAWL4AI_API_TOKEN:?", crawl)
        self.assertIn('user: "999:999"', crawl)
        self.assertIn("PLAYWRIGHT_BROWSERS_PATH:", crawl)
        self.assertIn('CODE_EGRESS_DNS_BIND: "crawl-egress-internal"', crawl_egress)
        self.assertIn('CODE_EGRESS_DNS_PORT: "53"', crawl_egress)
        web = _service_block(self.compose_text, "web")
        self.assertIn('LOCAL_SEARCH_CRAWL_JS_ENABLED: "${LOCAL_SEARCH_CRAWL_JS_ENABLED:-false}"', web)
        self.assertIn('LOCAL_SEARCH_CRAWL4AI_INGRESS_TOKEN:', web)

    def test_search_egress_is_allowlist_only_and_bound_internal(self):
        search_egress = _service_block(self.compose_text, "search-egress")
        self.assertIn('CODE_EGRESS_BIND: "search-egress-internal"', search_egress)
        self.assertNotIn("0.0.0.0", search_egress)
        self.assertNotIn("PUBLIC_ANY", search_egress)
        self.assertIn("CODE_EGRESS_STATIC_DOMAINS:", search_egress)
        self.assertIn("local-search-searxng:", search_egress)
        self.assertIn("local-search-out:", search_egress)

    def test_reranker_is_cpu_only_and_offline(self):
        block = _service_block(self.compose_text, "search-rerank")
        self.assertNotIn("devices:", block)
        self.assertNotIn("deploy:", block)
        self.assertIn('HF_HUB_OFFLINE: "1"', block)
        self.assertIn("local-search-rerank", block)
        self.assertNotIn("local-search-out", block)
        self.assertNotIn("local-search-crawl-out", block)

    def test_secrets_are_fail_closed_and_no_default_grants_file_mounted(self):
        self.assertIn("${SEARXNG_SECRET_KEY:?", self.compose_text)
        self.assertIn("${SEARXNG_EGRESS_TOKEN:?", self.compose_text)
        self.assertIn("${CRAWL4AI_EGRESS_TOKEN:?", self.compose_text)
        self.assertNotIn("egress-grants.example.json", self.compose_text)
        self.assertNotIn("search-egress-key", self.compose_text)
        self.assertNotIn("change-me", self.compose_text)
        self.assertNotIn("replace-with-local-token", self.compose_text)

    def test_feature_flag_and_external_fallback_default_off(self):
        web = _service_block(self.compose_text, "web")
        self.assertIn('NOEVIA_FEATURE_LOCAL_SEARCH: "${NOEVIA_FEATURE_LOCAL_SEARCH:-false}"', web)
        self.assertIn('LOCAL_SEARCH_FALLBACK_EXTERNAL: "${LOCAL_SEARCH_FALLBACK_EXTERNAL:-false}"', web)
        self.assertIn('LOCAL_SEARCH_CRAWL4AI_URL: "${LOCAL_SEARCH_CRAWL4AI_URL:-http://crawl-egress-api:11235}"', web)

    def test_searxng_post_privacy_no_limiter_and_explicit_engine_allowlist(self):
        crawl = _service_block(self.compose_text, "crawl4ai")
        self.assertIn('CRAWL4AI_TELEMETRY: "false"', crawl)
        self.assertIn('ANONYMIZED_TELEMETRY: "false"', crawl)
        self.assertIn('DO_NOT_TRACK: "1"', crawl)

        searxng = _service_block(self.compose_text, "searxng")
        self.assertIn('GRANIAN_LOG_ACCESS: "false"', searxng)
        self.assertRegex(
            searxng,
            r"(?m)^\s*-\s*/var/cache/searxng:(?=[^\n]*\bnoexec\b)(?=[^\n]*\bnosuid\b)(?=[^\n]*\buid=977\b)(?=[^\n]*\bgid=977\b)",
            "searxng /var/cache/searxng tmpfs must set noexec,nosuid,uid=977,gid=977",
        )
        self.assertIn('driver: "none"', searxng)
        self.assertIn('SEARXNG_UWSGI_DISABLE_LOGGING: "true"', searxng)

        self.assertIn('method: "POST"', self.settings_text)
        self.assertIn("limiter: false", self.settings_text)
        self.assertIn("public_instance: false", self.settings_text)
        self.assertIn("enable_metrics: false", self.settings_text)
        self.assertIn("debug: false", self.settings_text)
        self.assertIn("image_proxy: false", self.settings_text)
        self.assertIn('autocomplete: ""', self.settings_text)
        self.assertIn("keep_only:", self.settings_text)
        self.assertIn("- json", self.settings_text)
        self.assertFalse(LIMITER.exists(), "limiter.toml should not exist when limiter: false")

        self.assertIsInstance(self.example_grants, list)
        self.assertTrue(
            any(g.get("task") == "searxng" and g.get("static") is True for g in self.example_grants)
        )


if __name__ == "__main__":
    unittest.main()
