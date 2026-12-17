"""compose.cli-runner.yaml (subscription sign-in slice 1): the profile is off by default, the encrypted homes are
mounted into cli-runner only (never web), the limits and capabilities are the plan's, and the base stack is unchanged."""
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
OVERLAY = (ROOT / 'compose.cli-runner.yaml').read_text()
BASE = (ROOT / 'compose.yaml').read_text()


def block(text, name, indent=2):
    """The lines of the mapping `name:` at `indent` spaces, up to the next key at that indent or less."""
    lines = text.splitlines()
    head = ' ' * indent + name + ':'
    start = next(i for i, l in enumerate(lines) if l.rstrip() == head)
    out = []
    for l in lines[start + 1:]:
        if l.strip() and not l.startswith(' ' * (indent + 1)) and not l.lstrip().startswith('#'):
            break
        out.append(l)
    return '\n' + '\n'.join(l for l in out if not l.lstrip().startswith('#'))


class CliRunnerOverlay(unittest.TestCase):
    def test_profile_is_off_by_default(self):
        runner = block(OVERLAY, 'cli-runner')
        self.assertRegex(runner, r'\n    profiles: \[cli-runner\]')
        self.assertNotIn('cli-runner', BASE, 'the base stack does not name the runner')

    def test_homes_sit_at_the_container_root_outside_any_checkout(self):
        """The pinned agy contacts the git remote of the repository it runs in, and its workspace is `<homes>/.agy-workspace`:
        the homes must be a top-level path of the container (its only ancestor is /), and the image must carry no repository.
        (The host path of the bind is in a repository on the production host; the container never sees it.)"""
        runner = block(OVERLAY, 'cli-runner')
        self.assertRegex(runner, r'\n      CLI_RUNNER_HOMES: /homes\n')
        self.assertRegex(runner, r'target: /homes\n')
        docker = (ROOT / 'deploy/cli-runner/Dockerfile').read_text()
        self.assertNotRegex(docker, r'(?m)^\s*COPY\s+(--[a-z-]+=\S+\s+)*(\.|\.git|\*)\s', 'no whole-tree COPY')
        self.assertNotIn('.git', ''.join(l for l in docker.splitlines() if l.lstrip().startswith('COPY')))

    def test_homes_are_a_bind_into_the_runner_only(self):
        runner = block(OVERLAY, 'cli-runner')
        web = block(OVERLAY, 'web')
        self.assertIn('source: ${COWORK_CLI_HOMES:-/mnt/docker/appdata/cowork/cli-homes}', runner)
        self.assertIn('target: /homes', runner)
        self.assertIn('create_host_path: false', runner)
        self.assertNotIn('homes', web.replace('cli-run:/run/noevia-cli:ro', ''))
        self.assertIn('- cli-run:/run/noevia-cli:ro', web)
        self.assertIn('CLI_RUNNER_HOMES_MARKER: .noevia-cli-homes', runner)

    def test_limits_capabilities_and_isolation(self):
        runner = block(OVERLAY, 'cli-runner')
        for line in ('mem_limit: 3g', 'pids_limit: 512', 'cpus: 2.0', 'read_only: true', 'init: true',
                     'cap_drop: [ALL]', 'cap_add: [SETUID, SETGID, CHOWN, DAC_OVERRIDE, KILL]',
                     'security_opt: [no-new-privileges:true]', 'networks: [cli]'):
            self.assertIn('\n    ' + line, runner, line)
        self.assertRegex(OVERLAY, r'networks:\n  # [^\n]*\n  cli:\n    internal: true')
        self.assertNotRegex(runner, r'privileged|/var/run/docker.sock|network_mode')

    def test_cli_egress_is_the_only_way_out(self):
        """Slice 1b: the runner's CLIs go out only through cli-egress, under the grants the runner writes."""
        runner = block(OVERLAY, 'cli-runner')
        egress = block(OVERLAY, 'cli-egress')
        web = block(OVERLAY, 'web')
        self.assertIn('CLI_RUNNER_EGRESS_PROXY: http://cli-egress:8041', runner)
        self.assertIn('CLI_RUNNER_EGRESS_GRANTS: /run/cli-egress/grants.json', runner)
        self.assertIn('CLI_RUNNER_EGRESS_GID: "65532"', runner)
        self.assertNotIn('CLI_RUNNER_HTTPS_PROXY', runner, 'one proxy for every CLI is gone')
        self.assertIn('- cli-egress-grants:/run/cli-egress\n', runner + '\n')
        for want in ('profiles: [cli-runner]', 'read_only: true', 'user: "65532:65532"', 'cap_drop: [ALL]',
                     'security_opt: [no-new-privileges:true]', 'networks: [cli, cli-out]',
                     '- cli-egress-grants:/run/cli-egress:ro', 'CODE_EGRESS_GRANTS_FILE: /run/cli-egress/grants.json'):
            self.assertIn(want, egress)
        self.assertNotIn('cap_add', egress)
        self.assertNotIn('cli-egress', web, 'web never sees the grants')
        self.assertNotIn('homes', egress)
        # cli stays internal; cli-out is the proxy's alone.
        self.assertRegex(OVERLAY, r'\n  cli:\n    internal: true')
        self.assertEqual(OVERLAY.count('cli-out'), 2, 'declared once, used by cli-egress only')

    def test_release_hooks_recreate_the_proxy_after_the_grants(self):
        hooks = (ROOT / 'deploy/cli-runner/release-hooks.sh').read_text()
        start = hooks[hooks.index('  start)'):hooks.index('  stop)')]
        up = start.index('up -d --no-deps cli-runner')
        began = start.index("{{.State.StartedAt}}")
        wait = start.index('test -S /run/noevia-cli/runner.sock')
        recreate = start.index('--force-recreate cli-egress')
        self.assertLess(up, began)
        self.assertLess(began, wait)
        self.assertLess(wait, recreate)
        # T2 #3944 F2: the wait proves THIS runner's start finished (socket newer than the container's start, grants
        # present), never only that a grants file exists (a stale one from the previous runner would pass).
        loop = start[wait - 200:recreate]
        self.assertIn('stat -c %Y /run/noevia-cli/runner.sock)" -ge "$1"', loop)
        self.assertIn('test -s /run/cli-egress/grants.json', loop)
        self.assertNotRegex(start, r'exec -T cli-runner test -s /run/cli-egress/grants.json; then')
        self.assertIn('exit 1', start, 'no fresh start: the proxy is not started')

    def test_no_secret_or_key_in_the_compose_file(self):
        self.assertNotRegex(OVERLAY, r'(?i)cli-homes\.key|luks|passphrase|sk-ant-|ya29\.')

    def test_the_flag_defaults_off(self):
        self.assertIn('NOEVIA_FEATURE_CLI_SIGN_IN: ${NOEVIA_FEATURE_CLI_SIGN_IN:-}', block(OVERLAY, 'web'))


if __name__ == '__main__':
    unittest.main()


class PinsEnvTracked(unittest.TestCase):
    def test_pins_env_is_not_ignored(self):
        # .gitignore has *.env; the Dockerfile COPYs pins.env, so it must be tracked (not silently dropped).
        import subprocess, pathlib
        root = pathlib.Path(__file__).resolve().parents[2]
        r = subprocess.run(["git", "check-ignore", "-q", "deploy/cli-runner/pins.env"], cwd=root)
        self.assertEqual(r.returncode, 1, "deploy/cli-runner/pins.env is gitignored")


class Pins(unittest.TestCase):
    """deploy/cli-runner/pins.env names real official releases: claude from Anthropic's release bucket (sha256 from
    its signed manifest), agy from Google's Antigravity bucket (sha512 from its updater manifest)."""

    def pins(self):
        out = {}
        for line in (ROOT / 'deploy/cli-runner/pins.env').read_text().splitlines():
            if line and not line.startswith('#'):
                k, _, v = line.partition('=')
                out[k] = v
        return out

    def test_official_clis_are_pinned_to_official_urls_with_digests(self):
        import re
        p = self.pins()
        self.assertRegex(p['CLAUDE_VERSION'], r'^\d+\.\d+\.\d+$')
        self.assertEqual(p['CLAUDE_URL'],
                         'https://downloads.claude.ai/claude-code-releases/%s/linux-x64/claude' % p['CLAUDE_VERSION'])
        self.assertRegex(p['CLAUDE_SHA256'], r'^[0-9a-f]{64}$')
        self.assertRegex(p['AGY_VERSION'], r'^\d+\.\d+\.\d+$')
        self.assertTrue(re.fullmatch(
            r'https://storage\.googleapis\.com/antigravity-public/antigravity-cli/%s-\d+/linux-x64/cli_linux_x64\.tar\.gz'
            % re.escape(p['AGY_VERSION']), p['AGY_URL']), p['AGY_URL'])
        self.assertRegex(p['AGY_SHA512'], r'^[0-9a-f]{128}$')
        # codex: OpenAI's own release asset on GitHub, the x86_64 musl build.
        self.assertRegex(p['CODEX_VERSION'], r'^\d+\.\d+\.\d+$')
        self.assertEqual(p['CODEX_URL'],
                         'https://github.com/openai/codex/releases/download/rust-v%s/codex-x86_64-unknown-linux-musl.tar.gz'
                         % p['CODEX_VERSION'])
        self.assertRegex(p['CODEX_SHA256'], r'^[0-9a-f]{64}$')
        # freebuff stays out (terminal only; its terms are re-read before it ships).
        self.assertEqual(p['FREEBUFF_VERSION'], '')

    def test_staged_clis_are_never_committed(self):
        gi = (ROOT / '.gitignore').read_text().splitlines()
        self.assertIn('/deploy/cli-runner/cli-pins/', gi)
        self.assertIn('/deploy/cli-runner/rs-pins/', gi)
