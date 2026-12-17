"""compose.yaml and the Unraid example pass the same environment keys to web (#4196).

core/server/deployment-config.test.cjs checks the same thing, but it finds its files from the layout of the other
repository (three levels up from core/server), so in this tree it cannot run on its own. This is the in-repo copy: key
names only; no value is read.
"""
import pathlib
import unittest

from deploy.tests.test_preflight_web_env_keys import compose_env_keys

ROOT = pathlib.Path(__file__).resolve().parents[2]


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


if __name__ == "__main__":
    unittest.main()
