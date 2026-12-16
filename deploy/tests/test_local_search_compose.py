import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPOSE = ROOT / "compose.local-search.yaml"
SETTINGS = ROOT / "deploy" / "local-search" / "searxng" / "settings.yml"
LIMITER = ROOT / "deploy" / "local-search" / "searxng" / "limiter.toml"
GRANTS = ROOT / "deploy" / "local-search" / "egress-grants.example.json"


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
        self.limiter_text = LIMITER.read_text(encoding="utf-8")
        self.grants = json.loads(GRANTS.read_text(encoding="utf-8"))

    def test_all_sidecars_are_profile_gated_hardened_and_unpublished(self):
        for svc in ("searxng", "crawl4ai", "search-rerank", "search-egress"):
            block = _service_block(self.compose_text, svc)
            self.assertRegex(block, r"profiles:\s*\[local-search\]", svc)
            self.assertRegex(block, r"read_only:\s*true", svc)
            self.assertRegex(block, r"cap_drop:\s*\[ALL\]", svc)
            self.assertIn("no-new-privileges:true", block, svc)
            self.assertIn("mem_limit:", block, svc)
            self.assertIn("pids_limit:", block, svc)
            self.assertNotIn("ports:", block, f"{svc} must not publish host ports")

    def test_third_party_images_use_pinned_sha256_digests(self):
        digest_re = re.compile(r"image:\s*\S+@sha256:[0-9a-f]{64}\b")
        for svc in ("searxng", "crawl4ai", "search-rerank"):
            block = _service_block(self.compose_text, svc)
            self.assertRegex(block, digest_re, f"{svc} must pin an @sha256 digest")

    def test_reranker_is_cpu_only_and_offline(self):
        block = _service_block(self.compose_text, "search-rerank")
        self.assertNotIn("devices:", block)
        self.assertNotIn("deploy:", block)
        self.assertIn('HF_HUB_OFFLINE: "1"', block)
        self.assertNotIn("local-search-out", block)

    def test_only_egress_proxy_bridges_outbound_network(self):
        for svc in ("searxng", "crawl4ai", "search-rerank"):
            block = _service_block(self.compose_text, svc)
            self.assertIn("local-search-internal", block, svc)
            self.assertNotIn("local-search-out", block, f"{svc} must not have direct egress")
        egress = _service_block(self.compose_text, "search-egress")
        self.assertIn("local-search-internal", egress)
        self.assertIn("local-search-out", egress)
        self.assertRegex(self.compose_text, r"(?ms)local-search-internal:\s+driver:\s+bridge\s+internal:\s+true")

    def test_feature_flag_and_external_fallback_default_off(self):
        web = _service_block(self.compose_text, "web")
        self.assertIn('NOEVIA_FEATURE_LOCAL_SEARCH: "${NOEVIA_FEATURE_LOCAL_SEARCH:-false}"', web)
        self.assertIn('LOCAL_SEARCH_FALLBACK_EXTERNAL: "${LOCAL_SEARCH_FALLBACK_EXTERNAL:-false}"', web)

    def test_no_telemetry_and_private_searxng_config(self):
        crawl = _service_block(self.compose_text, "crawl4ai")
        self.assertIn('CRAWL4AI_TELEMETRY: "false"', crawl)
        self.assertIn('ANONYMIZED_TELEMETRY: "false"', crawl)
        self.assertIn('DO_NOT_TRACK: "1"', crawl)

        self.assertIn("public_instance: false", self.settings_text)
        self.assertIn("enable_metrics: false", self.settings_text)
        self.assertIn("debug: false", self.settings_text)
        self.assertIn("image_proxy: false", self.settings_text)
        self.assertIn('autocomplete: ""', self.settings_text)
        self.assertIn("- json", self.settings_text)

        self.assertIn("link_token = false", self.limiter_text)
        self.assertIn("pass_searxng_org = false", self.limiter_text)

        self.assertIsInstance(self.grants, list)
        self.assertTrue(any(g.get("task") == "searxng" and len(g.get("domains", [])) >= 3 for g in self.grants))


if __name__ == "__main__":
    unittest.main()
