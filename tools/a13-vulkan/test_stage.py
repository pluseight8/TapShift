import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile

import stage


class StageTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.port = self.root / 'port.zip'
        self.result = self.root / 'stage'

    def test_bad_archive_and_existing_output_leave_no_changes(self):
        self.port.write_bytes(b'wrong version')
        with self.assertRaisesRegex(ValueError, 'archive'):
            stage.stage(self.port, self.root, self.result)
        self.assertEqual(list(self.root.iterdir()), [self.port])
        self.result.symlink_to(self.root / 'missing')
        with self.assertRaisesRegex(ValueError, 'already exists'):
            stage.stage(self.port, self.root, self.result)
        self.assertTrue(self.result.is_symlink())

    def test_only_the_twenty_companions_are_read_from_the_port(self):
        prefix = 'teto-a13/system/lib64/'
        with ZipFile(self.port, 'w') as archive:
            for i in range(20):
                archive.writestr(prefix + f'libberberis_proxy_test{i}.so', b'\0libvk2.so\0other')
            for name in (stage.PROXY, 'libvk2.so', 'libberberis_arm64.so', '../unexpected'):
                archive.writestr(prefix + name, b'not a companion')
        self.result.mkdir()
        with patch.object(stage, 'PORT_SHA256', stage.sha256(self.port)):
            stage.companions(self.port, self.result)
        self.assertEqual(len(list(self.result.iterdir())), 20)
        for path in self.result.iterdir():
            self.assertEqual(path.read_bytes(), b'\0libcxx.so\0other')

    def test_exact_library_count_does_not_substitute_for_identity(self):
        (self.root / 'host').mkdir()
        for i in range(22):
            (self.root / 'host' / f'wrong{i}.so').touch()
        with self.assertRaisesRegex(ValueError, 'pinned'):
            stage.audit(self.root)
        self.assertFalse((self.root / 'SHA256SUMS').exists())

    def test_reference_checks_both_file_set_and_content(self):
        (self.root / 'host').mkdir()
        (self.root / 'guest').mkdir()
        (self.root / 'host' / stage.PROXY).write_bytes(b'host')
        (self.root / 'guest' / stage.VULKAN).write_bytes(b'guest')
        self.result.mkdir()
        (self.result / stage.PROXY).write_bytes(b'host')
        with self.assertRaisesRegex(ValueError, 'library set'):
            stage.verify_reference(self.root, self.result)
        guest = self.result / 'guest-libvulkan.so'
        guest.write_bytes(b'guest')
        stage.verify_reference(self.root, self.result)
        guest.write_bytes(b'guest!')
        with self.assertRaisesRegex(ValueError, 'guest-libvulkan'):
            stage.verify_reference(self.root, self.result)


if __name__ == '__main__':
    unittest.main()
