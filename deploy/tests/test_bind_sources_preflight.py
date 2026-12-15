"""up.sh must refuse to start a service whose bind source is missing (Docker would create an empty root-owned dir).

Incident 2026-12-11: a deleted archive directory was re-created EMPTY by Docker at the next web recreate, hiding the
loss for days. These tests run the real up.sh with a fake docker and php and the real jq.
"""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

UP = Path(__file__).resolve().parents[1] / 'preflight' / 'up.sh'


@unittest.skipUnless(shutil.which('jq'), 'jq is required by the guard under test')
class BindSourceGuard(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name).resolve()
        self.addCleanup(self.tmp.cleanup)
        self.log = self.root / 'calls'
        self.project = self.root / 'proj'
        self.project.mkdir()
        self.cfg = self.root / 'config.json'

    def write_docker(self):
        docker = self.root / 'docker'
        docker.write_text('''#!/bin/bash
printf '<%s>' "$@" >> "$QA_LOG"; printf '\\n' >> "$QA_LOG"
if [[ " $* " == *" config "* && " $* " != *" --services "* ]]; then cat "$QA_CONFIG"; fi
''')
        docker.chmod(0o700)
        php = self.root / 'php'
        php.write_text('#!/bin/bash\ncat >/dev/null\n')
        php.chmod(0o700)

    def config(self, services):
        self.cfg.write_text(json.dumps({'services': services}))

    def svc(self, *sources, extra=None):
        vols = [{'type': 'bind', 'source': str(s), 'target': f'/m{i}'} for i, s in enumerate(sources)]
        vols += extra or []
        return {'volumes': vols}

    def run_up(self, *args, env=None):
        self.write_docker()
        e = {k: v for k, v in os.environ.items() if k not in ('BIND_SOURCE_GUARD', 'BIND_SOURCE_ALLOW_FILE')}
        e.update({'PATH': f'{self.root}{os.pathsep}{e["PATH"]}', 'QA_LOG': str(self.log), 'QA_CONFIG': str(self.cfg),
                  'COWORK_PROJECT_DIR': str(self.project)})
        e.update(env or {})
        return subprocess.run(['bash', str(UP), *(args or ('--', '-d'))], env=e, capture_output=True, text=True, timeout=60)

    def started(self):
        return self.log.exists() and '<up>' in self.log.read_text()

    def test_missing_source_is_refused_and_nothing_is_started(self):
        gone = self.root / 'archive'
        self.config({'web': self.svc(gone)})
        r = self.run_up()
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn(f'bind_source_missing service=web source={gone}', r.stderr)
        self.assertFalse(self.started())
        self.assertFalse(gone.exists(), 'the guard must never create the directory itself')

    def test_existing_sources_start_normally(self):
        have = self.root / 'archive'
        have.mkdir()
        self.config({'web': self.svc(have)})
        r = self.run_up('--', '-d', '--no-build')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue(self.started())

    def test_dangling_symlink_counts_as_missing(self):
        link = self.root / 'archive'
        link.symlink_to(self.root / 'nowhere')
        self.config({'web': self.svc(link)})
        r = self.run_up()
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertFalse(self.started())

    def test_only_services_being_started_are_checked(self):
        gone = self.root / 'other-service-data'
        have = self.root / 'web-data'
        have.mkdir()
        self.config({'web': self.svc(have), 'diary': self.svc(gone)})
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 0, r.stderr)
        r = self.run_up('--', '-d', '--no-deps', 'diary')
        self.assertEqual(r.returncode, 3, r.stderr)
        r = self.run_up('--', '-d')  # nothing named: every service is started
        self.assertEqual(r.returncode, 3, r.stderr)

    def test_other_mount_types_and_empty_config_are_ignored(self):
        self.config({'web': {'volumes': [{'type': 'volume', 'source': 'named', 'target': '/n'},
                                         {'type': 'tmpfs', 'target': '/t'}]}, 'x': {}})
        self.assertEqual(self.run_up().returncode, 0)
        self.cfg.write_text('{}')
        self.assertEqual(self.run_up().returncode, 0)

    def test_allow_file_lists_a_source_meant_to_be_created(self):
        gone = self.root / 'first-start-dir'
        self.config({'web': self.svc(gone)})
        allow = self.root / 'allow.txt'
        allow.write_text(f'# created on first start\n{gone}   # web cache\n\n')
        r = self.run_up(env={'BIND_SOURCE_ALLOW_FILE': str(allow)})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('WARN: bind source', r.stderr)
        # A near-miss in the list must not allow it.
        allow.write_text(f'{gone}/sub\n')
        self.assertEqual(self.run_up(env={'BIND_SOURCE_ALLOW_FILE': str(allow)}).returncode, 3)

    def test_the_off_switch_is_loud(self):
        self.config({'web': self.svc(self.root / 'gone')})
        r = self.run_up(env={'BIND_SOURCE_GUARD': 'off'})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('BIND_SOURCE_GUARD=off', r.stderr)

    def test_exact_incident_shape_read_only_archive_mount(self):
        """PB72 shape: a read-only bind of the archive into web. Missing source must stop the recreate."""
        arc = self.root / 'ai-models' / 'archive'
        self.config({'web': self.svc(extra=[{'type': 'bind', 'source': str(arc), 'target': '/archive', 'read_only': True}])})
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn('target=/archive', r.stderr)
        self.assertFalse(self.started())
        arc.mkdir(parents=True)
        self.assertEqual(self.run_up('--', '-d', '--no-deps', 'web').returncode, 0)

    def test_fails_closed_without_jq(self):
        self.config({'web': self.svc(self.root / 'gone')})
        bindir = self.root / 'bin'
        bindir.mkdir()
        for tool in ('bash', 'dirname', 'cat', 'printf', 'env', 'grep', 'sed', 'cd', 'pwd'):
            found = shutil.which(tool)
            if found:
                (bindir / tool).symlink_to(found)
        self.write_docker()
        e = {'PATH': f'{self.root}{os.pathsep}{bindir}', 'QA_LOG': str(self.log), 'QA_CONFIG': str(self.cfg),
             'COWORK_PROJECT_DIR': str(self.project)}
        r = subprocess.run([shutil.which('bash'), str(UP), '--', '-d'], env=e, capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn('jq is required', r.stderr)
        self.assertFalse(self.started())


if __name__ == '__main__':
    unittest.main()
