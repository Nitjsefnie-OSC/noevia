"""Offline adversarial archive cases for the native verifier image source pin."""
import gzip
import hashlib
import importlib.util
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location('source', Path(__file__).parents[1] / 'verify-native-source.py')
source = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(source)


def archive(rows, stamp=1):
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode='w') as tar:
        for name, kind, payload, mode in rows:
            info = tarfile.TarInfo(name)
            info.mtime = stamp
            info.uid = stamp
            info.gid = stamp
            info.mode = mode
            if kind == 'directory':
                info.type = tarfile.DIRTYPE
            elif kind == 'symlink':
                info.type = tarfile.SYMTYPE
                info.linkname = payload
            elif kind == 'hardlink':
                info.type = tarfile.LNKTYPE
                info.linkname = payload
            else:
                info.size = len(payload)
            tar.addfile(info, io.BytesIO(payload) if kind == 'file' else None)
    return output.getvalue()


ROWS = [('root', 'directory', None, 0o755),
        ('root/src', 'directory', None, 0o755),
        ('root/src/main', 'file', b'reviewed source', 0o644),
        ('root/build', 'file', b'#!/bin/sh\n', 0o755)]


class ReviewedSource(unittest.TestCase):
    def test_compression_owner_timestamp_do_not_change_content_pin(self):
        first = archive(ROWS)
        digest, _ = source.inspect(first, 'root')
        second = gzip.compress(archive(list(reversed(ROWS)), stamp=900), mtime=99)
        self.assertEqual(source.inspect(second, 'root')[0], digest)
        with tempfile.TemporaryDirectory() as parent:
            dest = Path(parent) / 'verified'
            self.assertEqual(source.extract(second, 'root', digest, dest), digest)
            self.assertEqual((dest / 'src/main').read_bytes(), b'reviewed source')
            self.assertEqual((dest / 'build').stat().st_mode & 0o7777, 0o755)
            self.assertEqual((dest / 'src/main').stat().st_mode & 0o7777, 0o644)
            with self.assertRaises(FileExistsError):
                source.extract(first, 'root', digest, dest)

    def test_contents_path_set_and_exec_mode_are_bound_before_any_write(self):
        digest, _ = source.inspect(archive(ROWS), 'root')
        variants = [ROWS[:-1], ROWS + [('root/extra', 'file', b'x', 0o644)],
                    ROWS[:-1] + [('root/build', 'file', b'changed', 0o755)],
                    ROWS[:-1] + [('root/build', 'file', ROWS[-1][2], 0o644)]]
        for rows in variants:
            with self.subTest(rows=rows), tempfile.TemporaryDirectory() as parent:
                dest = Path(parent) / 'untouched'
                with self.assertRaises(ValueError):
                    source.extract(archive(rows), 'root', digest, dest)
                self.assertFalse(dest.exists())

    def test_relative_links_are_preserved_but_never_traversed(self):
        rows = ROWS + [('root/link', 'symlink', 'src/main', 0o777)]
        data = archive(rows)
        digest, _ = source.inspect(data, 'root')
        with tempfile.TemporaryDirectory() as parent:
            dest = Path(parent) / 'verified'
            source.extract(data, 'root', digest, dest)
            self.assertTrue((dest / 'link').is_symlink())
            self.assertEqual((dest / 'link').read_bytes(), b'reviewed source')
        bad = rows + [('root/link/child', 'file', b'outside', 0o644)]
        with self.assertRaises(ValueError):
            source.inspect(archive(bad), 'root')

    def test_refuses_ambiguous_escaping_duplicate_and_unsupported_entries(self):
        bad = [ROWS + [ROWS[-1]], ROWS + [ROWS[0]],
               ROWS + [('other/file', 'file', b'x', 0o644)],
               ROWS + [('root/../escape', 'file', b'x', 0o644)],
               ROWS + [('root/src//bad', 'file', b'x', 0o644)],
               ROWS + [('root/absolute', 'symlink', '/tmp/out', 0o777)],
               ROWS + [('root/escaping', 'symlink', '../out', 0o777)],
               ROWS + [('root/hard', 'hardlink', 'root/src/main', 0o644)],
               [('root/absent/file', 'file', b'x', 0o644)]]
        for rows in bad:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                source.inspect(archive(rows), 'root')

    def test_gnu_and_pax_sparse_entries_refuse_before_content_read_or_write(self):
        for sparse_kind in ['gnu', 'pax']:
            output = io.BytesIO()
            with tarfile.open(fileobj=output, mode='w', format=tarfile.PAX_FORMAT) as tar:
                root = tarfile.TarInfo('root')
                root.type = tarfile.DIRTYPE
                tar.addfile(root)
                member = tarfile.TarInfo('root/sparse')
                member.size = 1
                if sparse_kind == 'gnu':
                    member.type = tarfile.GNUTYPE_SPARSE
                else:
                    member.pax_headers = {'GNU.sparse.map': '0,1',
                                          'GNU.sparse.size': '32768',
                                          'GNU.sparse.name': 'root/sparse'}
                tar.addfile(member, io.BytesIO(b'x'))
            with self.subTest(kind=sparse_kind), tempfile.TemporaryDirectory() as parent:
                destination = Path(parent) / 'must-not-exist'
                with patch.object(tarfile.TarFile, 'extractfile',
                                  side_effect=AssertionError('sparse content was read')):
                    with self.assertRaisesRegex(ValueError, 'sparse source entry refused'):
                        source.extract(output.getvalue(), 'root', '0' * 64, destination)
                self.assertFalse(destination.exists())

    def test_aggregate_budget_rejects_before_reading_the_overbudget_file(self):
        data = archive([('root', 'directory', None, 0o755),
                        ('root/one', 'file', b'a' * 16, 0o644),
                        ('root/two', 'file', b'b' * 16, 0o644)])
        read_names = []
        original = tarfile.TarFile.extractfile
        def observed(tar, member):
            read_names.append(member.name)
            return original(tar, member)
        with tempfile.TemporaryDirectory() as parent:
            destination = Path(parent) / 'must-not-exist'
            with patch.object(source, 'MAX_CONTENT', 24, create=True), \
                    patch.object(tarfile.TarFile, 'extractfile', observed):
                with self.assertRaisesRegex(ValueError, 'aggregate source content limit'):
                    source.extract(data, 'root', '0' * 64, destination)
            self.assertEqual(read_names, ['root/one'])
            self.assertFalse(destination.exists())

    def test_compressed_bomb_and_input_size_are_bounded(self):
        old = source.MAX_ARCHIVE, source.MAX_EXPANDED, source.MAX_ENTRIES
        try:
            source.MAX_ARCHIVE = 2048
            source.MAX_EXPANDED = 4096
            with self.assertRaises(ValueError):
                source.inspect(b'x' * 4097, 'root')
            with self.assertRaises(ValueError):
                source.inspect(gzip.compress(b'\0' * 4097), 'root')
            source.MAX_ARCHIVE, source.MAX_EXPANDED = old[:2]
            source.MAX_ENTRIES = 2
            with self.assertRaises(ValueError):
                source.inspect(archive(ROWS), 'root')
        finally:
            source.MAX_ARCHIVE, source.MAX_EXPANDED, source.MAX_ENTRIES = old

    def test_no_network_fetch_mode_remains(self):
        # Monorepo layout: the source is the staged git archive (deploy/tools/stage-rs-pins.sh), never a download.
        text = (Path(__file__).parents[1] / 'verify-native-source.py').read_text()
        for word in ('urllib', 'codeload', 'gh_read', 'NOEVIA_READ_TOKEN', 'Authorization'):
            self.assertNotIn(word, text)
        with self.assertRaisesRegex(ValueError, 'invalid source verifier arguments'):
            source.main(['fetch', 'a' * 40, '0' * 64, '/must-not-exist'])

    def test_extract_accepts_a_git_archive_shaped_tar_by_content_digest(self):
        ref = 'b' * 40
        prefix = 'noevia-rs-' + ref
        rows = [(prefix, 'directory', None, 0o775),
                (prefix + '/src', 'directory', None, 0o775),
                (prefix + '/src/main', 'file', b'reviewed source', 0o664)]
        payload = archive(rows)
        digest, _ = source.inspect(gzip.compress(payload, mtime=0), prefix)
        with tempfile.TemporaryDirectory() as parent:
            staged = Path(parent) / (ref + '.tar')
            staged.write_bytes(payload)
            dest = Path(parent) / 'out'
            source.main(['extract', str(staged), prefix, digest, str(dest)])
            self.assertEqual((dest / 'src/main').read_bytes(), b'reviewed source')
            with self.assertRaisesRegex(ValueError, 'differs from reviewed'):
                source.main(['extract', str(staged), prefix, '0' * 64, str(Path(parent) / 'other')])
            self.assertFalse((Path(parent) / 'other').exists())


    def test_rejects_chained_relative_symlink_escape_and_cycles(self):
        # Two relative symlinks that individually stay inside root compose to escape it.
        escape_rows = [
            ('root', 'directory', None, 0o755),
            ('root/a', 'directory', None, 0o755),
            ('root/a/b', 'directory', None, 0o755),
            ('root/x', 'directory', None, 0o755),
            ('root/x/y', 'directory', None, 0o755),
            ('root/a/b/link1', 'symlink', '../..', 0o777),
            ('root/x/y/link2', 'symlink', '../../a/b/link1/../..', 0o777),
        ]
        with self.assertRaisesRegex(ValueError, 'escaping source link'):
            source.inspect(archive(escape_rows), 'root')

        cycle_rows = [
            ('root', 'directory', None, 0o755),
            ('root/l1', 'symlink', 'l2', 0o777),
            ('root/l2', 'symlink', 'l1', 0o777),
        ]
        with self.assertRaisesRegex(ValueError, 'source link loop or depth limit'):
            source.inspect(archive(cycle_rows), 'root')

        # Valid chained relative symlinks that stay inside root are still accepted.
        valid_rows = [
            ('root', 'directory', None, 0o755),
            ('root/a', 'directory', None, 0o755),
            ('root/a/b', 'directory', None, 0o755),
            ('root/c', 'directory', None, 0o755),
            ('root/c/target', 'file', b'ok', 0o644),
            ('root/a/b/l1', 'symlink', '../../c', 0o777),
            ('root/l2', 'symlink', 'a/b/l1/target', 0o777),
        ]
        digest, _ = source.inspect(archive(valid_rows), 'root')
        self.assertEqual(len(digest), 64)


if __name__ == '__main__':
    unittest.main()
