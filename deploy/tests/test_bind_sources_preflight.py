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
        self.conf = self.root / 'bind-guard.conf'

    def write_docker(self):
        docker = self.root / 'docker'
        docker.write_text('''#!/bin/bash
printf '<%s>' "$@" >> "$QA_LOG"; printf '\\n' >> "$QA_LOG"
if [[ " $* " == *" config "* && " $* " != *" --services "* ]]; then
  printf 'ENV NOEVIA_ARCHIVE_SOURCE=%s\\n' "${NOEVIA_ARCHIVE_SOURCE-unset}" >> "$QA_LOG"
  sed "s|@ARC@|${NOEVIA_ARCHIVE_SOURCE:-}|g" "$QA_CONFIG"
fi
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
        e = {k: v for k, v in os.environ.items() if not k.startswith('BIND_') and k != 'NOEVIA_ARCHIVE_SOURCE'}
        e.update({'BIND_GUARD_CONF': str(self.conf), 'BIND_GUARD_LOG': str(self.root / 'guard.log'),
                  'BIND_FALLBACK_DIR': str(self.root / 'empty-bind'),'PATH': f'{self.root}{os.pathsep}{e["PATH"]}', 'QA_LOG': str(self.log), 'QA_CONFIG': str(self.cfg),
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

    # ---- review round 2 (I8, I9-adjacent decision, I11) ----
    def config_text(self):
        return self.log.read_text()

    def arc_service(self):
        return {'web': {'volumes': [{'type': 'bind', 'source': '@ARC@', 'target': '/archive', 'read_only': True}]}}

    def optional_archive(self, path):
        self.conf.write_text(f'# archive is optional\noptional-var NOEVIA_ARCHIVE_SOURCE={path}\n')

    def test_I11_depends_on_is_walked_transitively(self):
        gone = self.root / 'db-data'
        have = self.root / 'web-data'
        have.mkdir()
        self.config({'web': {**self.svc(have), 'depends_on': {'api': {'condition': 'service_started'}}},
                     'api': {**self.svc(), 'depends_on': ['db']},
                     'db': self.svc(gone)})
        r = self.run_up('--', '-d', 'web')
        self.assertEqual(r.returncode, 3, 'a dependency two levels down is started too: ' + r.stderr)
        self.assertIn('service=db', r.stderr)
        self.assertFalse(self.started())
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 0, '--no-deps starts only the named service: ' + r.stderr)
        gone.mkdir()
        self.assertEqual(self.run_up('--', '-d', 'web').returncode, 0)

    def test_I11_depends_on_cycle_terminates(self):
        have = self.root / 'd'
        have.mkdir()
        self.config({'a': {**self.svc(have), 'depends_on': ['b']}, 'b': {**self.svc(have), 'depends_on': ['a']}})
        self.assertEqual(self.run_up('--', '-d', 'a').returncode, 0)

    def test_I8_optional_archive_missing_starts_web_without_it_and_alerts(self):
        arc = self.root / 'ai-models' / 'archive'
        self.optional_archive(arc)
        self.config(self.arc_service())
        alert = self.root / 'alert.txt'
        r = self.run_up('--', '-d', '--no-deps', 'web', env={'BIND_ALERT_CMD': f'printf "%s\\n" "$1" >> {alert}'})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue(self.started(), 'a missing OPTIONAL archive must not keep web down')
        self.assertIn(f'NOEVIA_ARCHIVE_SOURCE={self.root / "empty-bind"}', self.config_text())
        self.assertTrue((self.root / 'empty-bind').is_dir())
        self.assertFalse(arc.exists(), 'the guard never creates the archive')
        self.assertIn('BIND DEGRADED', r.stderr)
        self.assertIn('BIND DEGRADED', (self.root / 'guard.log').read_text())
        self.assertIn('BIND DEGRADED', alert.read_text())
        self.assertEqual(list((self.root / 'empty-bind').iterdir()), [], 'the fallback stays empty')

    def test_I8_optional_archive_without_sentinel_or_only_markers_is_degraded(self):
        arc = self.root / 'archive'
        arc.mkdir()
        self.optional_archive(arc)
        self.config(self.arc_service())
        (arc / 'model.gguf').write_text('x')  # data but no sentinel
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('BIND DEGRADED', r.stderr)
        self.assertIn(f'NOEVIA_ARCHIVE_SOURCE={self.root / "empty-bind"}', self.config_text())
        self.log.unlink()
        (arc / 'model.gguf').unlink()  # Docker-created empty shape + marker files only
        (arc / '.noevia-bind-id').write_text('id')
        (arc / 'README.PROTECTED').write_text('p')
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('BIND DEGRADED', r.stderr)
        self.assertIn(f'NOEVIA_ARCHIVE_SOURCE={self.root / "empty-bind"}', self.config_text())

    def test_I8_optional_archive_present_with_sentinel_is_mounted_for_real(self):
        arc = self.root / 'archive'
        arc.mkdir()
        (arc / '.noevia-bind-id').write_text('id')
        (arc / 'model.gguf').write_text('x')
        self.optional_archive(arc)
        self.config(self.arc_service())
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn('BIND DEGRADED', r.stderr)
        self.assertIn(f'NOEVIA_ARCHIVE_SOURCE={arc}', self.config_text())
        self.assertFalse((self.root / 'guard.log').exists())

    def test_I8_required_bind_still_refuses_in_the_same_run_as_a_degraded_optional(self):
        arc = self.root / 'archive'
        db = self.root / 'db-data'
        self.optional_archive(arc)
        self.config({'web': {'volumes': [{'type': 'bind', 'source': '@ARC@', 'target': '/archive'},
                                         {'type': 'bind', 'source': str(db), 'target': '/db'}]}})
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn(f'bind_source_missing service=web source={db}', r.stderr)
        self.assertIn('BIND DEGRADED', r.stderr)
        self.assertFalse(self.started())

    def test_I8_sentinel_required_bind_refuses_when_sentinel_or_contents_missing(self):
        db = self.root / 'db-data'
        db.mkdir()
        self.conf.write_text(f'sentinel {db}\n')
        self.config({'web': self.svc(db)})
        r = self.run_up('--', '-d', '--no-deps', 'web')  # exists, but empty (Docker-created shape)
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn('bind_sentinel_missing', r.stderr)
        (db / 'data.bin').write_text('x')  # data, no sentinel
        self.assertEqual(self.run_up('--', '-d', '--no-deps', 'web').returncode, 3)
        (db / 'data.bin').unlink()
        (db / '.noevia-bind-id').write_text('id')  # sentinel only: nothing in it
        self.assertEqual(self.run_up('--', '-d', '--no-deps', 'web').returncode, 3)
        (db / 'data.bin').write_text('x')
        r = self.run_up('--', '-d', '--no-deps', 'web')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue(self.started())

    def test_I8_bad_conf_fails_closed_and_off_switch_is_logged(self):
        self.conf.write_text('frobnicate /x\n')
        self.config({})
        r = self.run_up()
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn('unknown directive', r.stderr)
        self.assertFalse(self.started())
        self.conf.write_text('optional-var BAD-NAME=/x\n')
        self.assertEqual(self.run_up().returncode, 2)
        r = self.run_up(env={'BIND_SOURCE_GUARD': 'off'})
        self.assertIn('BIND_SOURCE_GUARD=off', (self.root / 'guard.log').read_text())


PREFLIGHT = UP.parent


@unittest.skipUnless(shutil.which('jq'), 'jq is required by the guard under test')
class BindGuardReReview(BindSourceGuard):
    """T2 re-review of the bind guard (M-A..M-D, I8). Reuses the harness of BindSourceGuard."""

    def make_state(self, name='state', *, sentinel=False, data=False):
        d = self.root / name
        d.mkdir(exist_ok=True)
        if sentinel:
            (d / '.noevia-bind-id').write_text('id')
        if data:
            (d / 'data.bin').write_text('x')
        return d

    def web_binds(self, *sources_targets, ro=False):
        self.config({'web': {'volumes': [{'type': 'bind', 'source': str(s), 'target': t, **({'read_only': True} if ro else {})}
                                         for s, t in sources_targets]}})

    def up_web(self, **kw):
        return self.run_up('--', '-d', '--no-deps', 'web', **kw)

    # ---- M-A: the variable has a default and the guard-off path still points at the real archive ----
    def test_MA_guard_off_still_exports_the_optional_var(self):
        arc = self.make_state('archive', sentinel=True, data=True)
        self.optional_archive(arc)
        self.config(self.arc_service())
        r = self.up_web(env={'BIND_SOURCE_GUARD': 'off'})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn(f'NOEVIA_ARCHIVE_SOURCE={arc}', self.config_text(), 'off must not leave the variable unset')
        self.assertIn('BIND_SOURCE_GUARD=off', r.stderr)

    def test_MA_guard_off_tolerates_a_broken_conf(self):
        self.conf.write_text('frobnicate /x\noptional-var BAD=/y\n')
        self.config({})
        r = self.run_up(env={'BIND_SOURCE_GUARD': 'off'})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('ignoring', r.stderr)

    # ---- M-B: an optional-var can never cover a required bind ----
    def test_MB_optional_var_over_a_sentinel_path_is_refused(self):
        state = self.make_state()
        self.config({'web': {'volumes': [{'type': 'bind', 'source': '@ARC@', 'target': '/data'}]}})
        for line in (f'sentinel {state}\noptional-var NOEVIA_STATE_SOURCE={state}\n',
                     f'sentinel {state}\noptional-var NOEVIA_STATE_SOURCE={state}/\n',
                     f'sentinel {state}\noptional-var NOEVIA_STATE_SOURCE={state}/sub\n',
                     f'sentinel {state}/sub\noptional-var NOEVIA_STATE_SOURCE={state}\n'):
            self.conf.write_text(line)
            r = self.up_web()
            self.assertEqual(r.returncode, 2, (line, r.stderr))
            self.assertIn('covers the required (sentinel) path', r.stderr)
            self.assertFalse(self.started(), line)
        alias = self.root / 'state-alias'
        alias.symlink_to(state)
        self.conf.write_text(f'sentinel {state}\noptional-var NOEVIA_STATE_SOURCE={alias}\n')
        self.assertEqual(self.up_web().returncode, 2, 'a symlink alias is the same directory')

    def test_MB_optional_var_must_be_a_NOEVIA_SOURCE_name(self):
        for name in ('COWORK_STATE_DIR', 'COMPOSE_FILE', 'PATH', 'NOEVIA_ARCHIVE', 'NOEVIA_x_SOURCE'):
            self.conf.write_text(f'optional-var {name}=/x\n')
            self.config({})
            r = self.run_up()
            self.assertEqual(r.returncode, 2, name + r.stderr)
            self.assertIn('bad optional-var line', r.stderr)
        self.conf.write_text('optional-var NOEVIA_MODEL_ARCHIVE_SOURCE=/x\n')
        self.assertEqual(self.run_up().returncode, 0)

    def test_MB_the_fallback_may_only_stand_in_for_a_read_only_mount(self):
        arc = self.root / 'archive'  # missing: degraded
        self.optional_archive(arc)
        self.config({'web': {'volumes': [{'type': 'bind', 'source': '@ARC@', 'target': '/archive'}]}})  # writable
        r = self.up_web()
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn('bind_fallback_not_read_only service=web', r.stderr)
        self.assertFalse(self.started())
        self.config(self.arc_service())
        self.assertEqual(self.up_web().returncode, 0)

    # ---- M-C: the fallback is checked before every use ----
    def test_MC_a_fresh_fallback_is_created_empty_and_read_only(self):
        self.optional_archive(self.root / 'gone')
        self.config(self.arc_service())
        self.assertEqual(self.up_web().returncode, 0)
        fb = self.root / 'empty-bind'
        self.assertEqual(list(fb.iterdir()), [])
        self.assertEqual(oct(fb.stat().st_mode & 0o777), '0o555')

    def test_MC_a_fallback_with_content_is_refused(self):
        self.optional_archive(self.root / 'gone')
        self.config(self.arc_service())
        fb = self.root / 'empty-bind'
        fb.mkdir()
        (fb / 'fake-model.gguf').write_text('x')
        (fb / '.noevia-bind-id').write_text('id')
        fb.chmod(0o755)
        r = self.up_web()
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn('bind_fallback_unsafe', r.stderr)
        self.assertIn('not empty', r.stderr)
        self.assertFalse(self.started())

    def test_MC_a_writable_or_symlinked_fallback_is_refused(self):
        self.optional_archive(self.root / 'gone')
        self.config(self.arc_service())
        fb = self.root / 'empty-bind'
        fb.mkdir()
        fb.chmod(0o755)
        r = self.up_web()
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn('writable', r.stderr)
        fb.rmdir()
        real = self.root / 'real-empty'
        real.mkdir()
        real.chmod(0o555)
        fb.symlink_to(real)
        r = self.up_web()
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn('not a plain directory', r.stderr)
        self.assertFalse(self.started())

    # ---- M-D: sentinels match by real path ----
    def test_MD_trailing_slash_symlink_alias_and_subdir_cannot_dodge_a_sentinel(self):
        state = self.make_state()  # exists and is EMPTY: the Docker-created shape
        alias = self.root / 'state-alias'
        alias.symlink_to(state)
        sub = state / 'web'
        sub.mkdir()
        cases = [(f'sentinel {state}/\n', state), (f'sentinel {state}\n', f'{state}/'), (f'sentinel {alias}\n', state),
                 (f'sentinel {state}\n', alias), (f'sentinel {state}\n', sub), (f'sentinel {state}//\n', sub)]
        for conf, bound in cases:
            self.conf.write_text(conf)
            self.web_binds((bound, '/m'))
            r = self.up_web()
            self.assertEqual(r.returncode, 3, (conf, bound, r.stderr))
            self.assertIn('bind_sentinel_missing', r.stderr)
            self.assertFalse(self.started())
            if self.log.exists():
                self.log.unlink()
        # the same binds start once the sentinel directory holds its sentinel and data
        (state / '.noevia-bind-id').write_text('id')
        (state / 'data.bin').write_text('x')
        for conf, bound in cases:
            self.conf.write_text(conf)
            self.web_binds((bound, '/m'))
            self.assertEqual(self.up_web().returncode, 0, (conf, bound))

    def test_MD_a_bind_next_to_a_sentinel_directory_is_not_caught(self):
        state = self.make_state()
        other = self.make_state('state-other')
        self.conf.write_text(f'sentinel {state}\n')
        self.web_binds((other, '/m'))
        self.assertEqual(self.up_web().returncode, 0, 'a sibling whose name starts the same is not under the sentinel')

    # ---- I8: required binds by container path (the shipped default) ----
    def test_I8_sentinel_target_requires_the_sentinel_whatever_the_host_path(self):
        state = self.make_state()
        self.conf.write_text('sentinel-target /app/server/ui-data\n')
        self.web_binds((state, '/app/server/ui-data'))
        r = self.up_web()
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn('sentinel-target /app/server/ui-data', r.stderr)
        (state / '.noevia-bind-id').write_text('id')
        self.assertEqual(self.up_web().returncode, 3, 'sentinel alone is an emptied directory')
        (state / 'data.bin').write_text('x')
        self.assertEqual(self.up_web().returncode, 0)
        other = self.make_state('other')
        self.web_binds((other, '/elsewhere'))
        self.assertEqual(self.up_web().returncode, 0, 'only the named mount point is required')

    def test_I8_the_default_conf_refuses_an_empty_state_dir_after_install(self):
        dest = self.root / 'installed'
        r = subprocess.run(['bash', str(PREFLIGHT / 'install.sh'), str(dest)], capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue((dest / 'bind-guard.conf').is_file(), 'install ships the default conf')
        web, diary = self.make_state('web'), self.make_state('diary')
        self.config({'web': {'volumes': [{'type': 'bind', 'source': str(web), 'target': '/app/server/ui-data'}]},
                     'diary': {'volumes': [{'type': 'bind', 'source': str(diary), 'target': '/app/data'}]}})
        self.write_docker()
        env = {k: v for k, v in os.environ.items() if not k.startswith('BIND_')}
        env.update({'PATH': f'{self.root}{os.pathsep}{env["PATH"]}', 'QA_LOG': str(self.log), 'QA_CONFIG': str(self.cfg),
                    'COWORK_PROJECT_DIR': str(self.project)})
        up = lambda: subprocess.run(['bash', str(dest / 'up.sh'), '--', '-d'], env=env, capture_output=True, text=True, timeout=60)
        r = up()
        self.assertEqual(r.returncode, 3, 'default install, empty state dirs: ' + r.stderr)
        self.assertIn('bind_sentinel_missing', r.stderr)
        self.assertFalse(self.started())
        for d in (web, diary):
            (d / '.noevia-bind-id').write_text('id')
            (d / 'data.bin').write_text('x')
        r = up()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue(self.started())

    def test_I8_install_creates_the_fallback_and_never_touches_an_existing_conf(self):
        dest = self.root / 'installed'
        install = lambda: subprocess.run(['bash', str(PREFLIGHT / 'install.sh'), str(dest)], capture_output=True, text=True, timeout=60)
        self.assertEqual(install().returncode, 0)
        fb = dest / 'empty-bind'
        self.assertEqual(list(fb.iterdir()), [])
        self.assertEqual(oct(fb.stat().st_mode & 0o777), '0o555')
        (dest / 'bind-guard.conf').write_text('# mine\nsentinel /x\n')
        r = install()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual((dest / 'bind-guard.conf').read_text(), '# mine\nsentinel /x\n')
        self.assertIn('kept the existing', r.stdout)
        # a fallback that holds something is not installed over: nothing changes
        fb.chmod(0o755)
        (fb / 'x').write_text('x')
        before = (dest / 'up.sh').stat().st_mtime_ns
        r = install()
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertIn('not an empty directory', r.stderr)
        self.assertEqual((dest / 'up.sh').stat().st_mtime_ns, before)

    # ---- T2 round 3: R3-12 (install prints the sentinel commands) and R3-13 (the restart claim was wrong) ----
    def install(self, dest, env_extra=None):
        self.write_docker()
        env = {k: v for k, v in os.environ.items() if not k.startswith(('BIND_', 'COWORK_'))}
        env.update({'PATH': f'{self.root}{os.pathsep}{env["PATH"]}', 'QA_LOG': str(self.log), 'QA_CONFIG': str(self.cfg)})
        env.update(env_extra or {})
        return subprocess.run(['bash', str(PREFLIGHT / 'install.sh'), str(dest)], env=env, capture_output=True, text=True, timeout=60)

    def test_R312_install_prints_the_exact_touch_paths_when_it_writes_the_conf(self):
        web, diary = self.make_state('web-data'), self.make_state('diary-data')
        self.config({'web': {'volumes': [{'type': 'bind', 'source': str(web), 'target': '/app/server/ui-data'}]},
                     'diary': {'volumes': [{'type': 'bind', 'source': str(diary), 'target': '/app/data'}]},
                     'other': {'volumes': [{'type': 'bind', 'source': str(self.root / 'nope'), 'target': '/x'}]}})
        r = self.install(self.root / 'installed', {'COWORK_PROJECT_DIR': str(self.project)})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn(f"touch '{web}/.noevia-bind-id'", r.stdout)
        self.assertIn(f"touch '{diary}/.noevia-bind-id'", r.stdout)
        self.assertNotIn('nope', r.stdout)
        self.assertRegex(r.stdout, r'next up\.sh EXITS 3')

    def test_R312_without_a_resolvable_project_it_prints_the_state_dir_form(self):
        r = self.install(self.root / 'installed')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('/.noevia-bind-id', r.stdout)
        self.assertIn('COWORK_STATE_DIR', r.stdout)
        self.assertIn('COWORK_WEB_STORAGE', r.stdout)
        self.assertRegex(r.stdout, r'next up\.sh EXITS 3')

    def test_R312_no_warning_when_the_conf_already_exists(self):
        dest = self.root / 'installed'
        self.assertEqual(self.install(dest).returncode, 0)
        r = self.install(dest)
        self.assertEqual(r.returncode, 0)
        self.assertNotIn('EXITS 3', r.stdout)
        self.assertNotIn('noevia-bind-id', r.stdout)

    def test_R313_the_docs_do_not_promise_that_a_restart_outside_up_sh_is_harmless(self):
        readme = (PREFLIGHT / 'README.md').read_text()
        step = (PREFLIGHT.parent / 'release-kit' / 'archive-step.sh').read_text()
        for name, text in (('README', readme), ('archive-step.sh', step)):
            self.assertNotIn('so nothing breaks', text, name)
            self.assertNotIn('nothing breaks, and web', text, name)
            self.assertIn('FAIL', text, name)
            self.assertIn('rollback', text, name)
            self.assertIn('04:10', text, name)


if __name__ == '__main__':
    unittest.main()
