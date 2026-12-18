"""#3547: System One decision deadline reaches web with a non-empty valid default in every compose copy.

Both core (system-one-router.cjs) and Rust (chat-prepare/src/system_one.rs) seal the code default at
250 ms and refuse startup when NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS is set to an empty string "".
Compose files must therefore forward NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS with a concrete integer
default in 50..=2000 high enough for a CPU decision model (>=1000 ms), never `${VAR:-}`.
"""
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
COMPOSE_COPIES = ['compose.yaml', 'deploy/examples/unraid-compose-manager.yml']
PREFLIGHT_KEYS = ROOT / 'deploy/preflight/web-env-keys.txt'
KEY = 'NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS'
DEFAULT_RE = re.compile(rf'^ {{6}}{KEY}: \$\{{{KEY}:-([0-9]{{1,5}})\}}$')


def web_env_lines(text):
    lines = text.split('\n')
    start = lines.index('  web:')
    body, in_env = [], False
    for line in lines[start + 1:]:
        if re.match(r'^ {2}\S', line):
            break
        if re.match(r'^ {4}environment:\s*$', line):
            in_env = True
            continue
        if in_env and re.match(r'^ {4}\S', line):
            break
        if in_env:
            body.append(line)
    return body


def check_deadline_passthrough(text):
    matches = [l for l in web_env_lines(text) if re.match(rf'^ {{6}}{KEY}:', l)]
    if len(matches) != 1:
        return f'{KEY}: expected 1 line in web.environment, found {len(matches)}'
    m = DEFAULT_RE.match(matches[0])
    if not m:
        return f'{KEY}: must have an integer default (empty refuses startup): {matches[0].strip()}'
    ms = int(m.group(1))
    if not (1000 <= ms <= 2000):
        return f'{KEY}: default {ms} ms must be in 1000..=2000 so CPU decision models do not starve'
    return None


class SystemOneComposeDeadlineTests(unittest.TestCase):
    def test_every_compose_copy_sets_valid_deadline_default(self):
        for name in COMPOSE_COPIES:
            with self.subTest(copy=name):
                self.assertIsNone(check_deadline_passthrough((ROOT / name).read_text(encoding='utf-8')))

    def test_preflight_and_env_example_include_deadline_key(self):
        listed = set(PREFLIGHT_KEYS.read_text(encoding='utf-8').split())
        self.assertIn(KEY, listed)
        env_example = (ROOT / '.env.example').read_text(encoding='utf-8')
        vals = re.findall(rf'^{KEY}=([0-9]{{1,5}})$', env_example, re.M)
        self.assertEqual(len(vals), 1)
        self.assertTrue(1000 <= int(vals[0]) <= 2000)

    def test_empty_or_too_low_default_is_rejected(self):
        empty = f'  web:\n    environment:\n      {KEY}: ${{{KEY}:-}}\n  diary:\n'
        self.assertIsNotNone(check_deadline_passthrough(empty))
        too_low = f'  web:\n    environment:\n      {KEY}: ${{{KEY}:-250}}\n  diary:\n'
        self.assertIsNotNone(check_deadline_passthrough(too_low))


if __name__ == '__main__':
    unittest.main()
