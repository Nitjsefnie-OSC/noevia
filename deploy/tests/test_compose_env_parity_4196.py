"""compose.yaml and the Unraid example pass the same environment keys to web (#4196).

core/server/deployment-config.test.cjs checks the same thing, but it finds its files from the layout of the other
repository (three levels up from core/server), so in this tree it cannot run on its own. This is the in-repo copy: key
names only; no value is read.
"""
import pathlib
import re
import unittest

from deploy.tests.test_preflight_web_env_keys import compose_env_keys

ROOT = pathlib.Path(__file__).resolve().parents[2]

def compose_service_scalar(text, service, field):
    """Top-level scalar value of `field:` inside `service:` in compose text, or None."""
    lines = text.split('\n')
    try:
        start = lines.index(f'  {service}:')
    except ValueError:
        return None
    pattern = re.compile(rf'^ {{4}}{re.escape(field)}:\s*([^#\n]+?)(?:\s+#.*)?$')
    for line in lines[start + 1:]:
        if re.match(r'^ {2}\S', line):
            break
        m = pattern.match(line)
        if m:
            return m.group(1).strip().strip('"\'')
    return None


class ComposeEnvParityTest(unittest.TestCase):
    def keys(self, rel):
        keys = compose_env_keys((ROOT / rel).read_text(), "web")
        self.assertTrue(keys, rel + " has no web environment")
        return keys

    def test_both_web_definitions_pass_the_same_keys(self):
        repo, unraid = set(self.keys("compose.yaml")), set(self.keys("deploy/examples/unraid-compose-manager.yml"))
        self.assertEqual(sorted(repo - unraid), [], "in compose.yaml but missing from the Unraid example")
        self.assertEqual(sorted(unraid - repo), [], "in the Unraid example but missing from compose.yaml")

    def test_the_quota_hub_keys_are_in_both(self):
        for rel in ("compose.yaml", "deploy/examples/unraid-compose-manager.yml"):
            keys = self.keys(rel)
            for key in ("NOEVIA_QUOTA_HUB_URL", "NOEVIA_QUOTA_HUB_TOKEN_FILE"):
                self.assertIn(key, keys, rel)


    def test_web_stop_grace_period_is_15s_in_both(self):
        # #2362 / #3564: both compose.yaml and the Unraid example must set stop_grace_period: 15s on web.
        for rel in ("compose.yaml", "deploy/examples/unraid-compose-manager.yml"):
            got = compose_service_scalar((ROOT / rel).read_text(), "web", "stop_grace_period")
            self.assertEqual(got, "15s", f"{rel}: web must set stop_grace_period: 15s")

    def test_stop_grace_period_helper_catches_missing_or_wrong_value(self):
        missing = "services:\n  web:\n    init: true\n  diary:\n    stop_grace_period: 15s\n"
        self.assertIsNone(compose_service_scalar(missing, "web", "stop_grace_period"))
        wrong = "services:\n  web:\n    stop_grace_period: 10s\n"
        self.assertNotEqual(compose_service_scalar(wrong, "web", "stop_grace_period"), "15s")

if __name__ == "__main__":
    unittest.main()
