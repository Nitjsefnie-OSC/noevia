"""deploy/release-kit/diary-lock-v4-to-v3.py: going back to an old build never drops a Diary lock."""
import importlib.util
import json
import os
import stat
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('v3', ROOT / 'deploy/release-kit/diary-lock-v4-to-v3.py')
v3 = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(v3)


def rec(tainted, first=10, last=20, floor=30, cleared=None):
    return {'tainted': tainted, 'firstTaintedAtMs': first, 'lastReadAtMs': last, 'minClearAtMs': floor,
            'clearedAtMs': cleared}


def doc(account=None, tokens=(), lineages=()):
    return {'version': 4, 'accountTaint': account or rec(False, 0, 0, 0),
            'tokens': {str(i): r for i, r in enumerate(tokens)},
            'sessionLineages': {str(i): r for i, r in enumerate(lineages)}}


class Convert(unittest.TestCase):
    def taint(self, d):
        return v3.v3_of(d)['taint']

    def test_any_active_lock_becomes_an_account_lock_with_the_latest_floor(self):
        for d in (doc(tokens=[rec(True)]), doc(lineages=[rec(True)]), doc(account=rec(True))):
            self.assertTrue(self.taint(d)['tainted'])
        t = self.taint(doc(account=rec(True, 5, 6, 7), tokens=[rec(True, 8, 90, 99), rec(False, 1, 200, 300, 301)]))
        self.assertEqual((t['firstTaintedAtMs'], t['lastReadAtMs'], t['minClearAtMs'], t['clearedAtMs']), (5, 90, 99, None))

    def test_nothing_active_stays_clear_and_valid_for_the_old_reader(self):
        for d in (doc(), doc(tokens=[rec(False, cleared=40)])):
            t = self.taint(d)
            self.assertFalse(t['tainted'])
            self.assertTrue(0 < t['firstTaintedAtMs'] and 0 < t['lastReadAtMs'] <= t['minClearAtMs'])

    def test_files(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / 'hermes-diary-tainted.json'
            p.write_text(json.dumps(doc(tokens=[rec(True)])))
            os.chmod(p, 0o600)
            before = p.read_text()
            self.assertEqual(v3.main([str(p)]), 0)
            self.assertEqual(json.loads(p.read_text())['version'], 3)
            self.assertEqual(stat.S_IMODE(p.stat().st_mode), 0o600)
            self.assertEqual(Path(str(p) + '.v4').read_text(), before)
            after = p.read_text()
            self.assertEqual(v3.main([str(p)]), 0)
            self.assertEqual(p.read_text(), after)
            for bad in ('{', '{"version": 5}', json.dumps(doc(tokens=[rec('yes')]))):
                p.write_text(bad)
                self.assertEqual(v3.main([str(p)]), 1)
                self.assertEqual(p.read_text(), bad)
            link = Path(td) / 'link.json'
            link.symlink_to(p)
            self.assertEqual(v3.main([str(link)]), 1)


if __name__ == '__main__':
    unittest.main()
