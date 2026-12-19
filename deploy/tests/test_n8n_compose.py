import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPOSE = ROOT / "compose.n8n.yaml"


def _service_block(text: str, name: str) -> str:
    pattern = rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  [a-zA-Z0-9_-]+:\n|^volumes:|^networks:|\Z)"
    m = re.search(pattern, text)
    if not m:
        raise AssertionError(f"service {name!r} not found in {COMPOSE}")
    return m.group(1)


def _tmpfs_entries(block: str) -> list[str]:
    m = re.search(r"(?ms)^    tmpfs:\n((?:      (?:- .*|#.*)\n|\s*\n)+)", block)
    if not m:
        raise AssertionError("tmpfs block not found in n8n service")
    entries = []
    for raw in m.group(1).splitlines():
        s = raw.strip()
        if not s or s.startswith("#"):
            continue
        if s.startswith("- "):
            val = s[2:].split("#", 1)[0].strip().strip('"').strip("'")
            entries.append(val)
    return entries


class N8nComposeTmpfsTests(unittest.TestCase):
    def setUp(self):
        self.n8n_block = _service_block(COMPOSE.read_text(encoding="utf-8"), "n8n")
        self.tmpfs = _tmpfs_entries(self.n8n_block)

    def test_n8n_is_read_only_and_drops_all_caps(self):
        self.assertRegex(self.n8n_block, r"read_only:\s*true")
        self.assertRegex(self.n8n_block, r"cap_drop:\s*\[ALL\]")

    def test_n8n_cache_tmpfs_is_writable_by_node_user(self):
        """Regression guard: bare n8n cache tmpfs inherits 0755 root:root on Docker 29+ restarts."""
        cache_prefix = "/home/node/.cache"  # host-hygiene: allow home-path -- container-internal path of the n8n image
        cache_entries = [e for e in self.tmpfs if e == cache_prefix or e.startswith(cache_prefix + ":")]
        self.assertEqual(len(cache_entries), 1, f"expected one {cache_prefix} tmpfs entry, got {cache_entries!r}")
        entry = cache_entries[0]
        self.assertIn(":", entry, f"{cache_prefix} tmpfs must declare mount options (not bare mount)")
        opts = set(entry.split(":", 1)[1].split(","))
        has_node_owner = {"uid=1000", "gid=1000"}.issubset(opts)
        has_world_sticky = "mode=1777" in opts
        self.assertTrue(
            has_node_owner or has_world_sticky,
            f"{cache_prefix} tmpfs must grant write access to node (uid=1000,gid=1000 or mode=1777); got {opts!r}",
        )
        if has_node_owner:
            modes = [o for o in opts if o.startswith("mode=")]
            self.assertTrue(modes, f"expected explicit mode= alongside uid/gid, got {opts!r}")
            self.assertIn(modes[0], {"mode=0700", "mode=700", "mode=0750", "mode=750", "mode=0755", "mode=755"})

    def test_n8n_tmp_tmpfs_declares_sticky_mode(self):
        tmp_entries = [e for e in self.tmpfs if e == "/tmp" or e.startswith("/tmp:")]
        self.assertEqual(len(tmp_entries), 1, f"expected one /tmp tmpfs entry, got {tmp_entries!r}")
        self.assertIn("mode=1777", tmp_entries[0].split(":", 1)[-1].split(","))


if __name__ == "__main__":
    unittest.main()
