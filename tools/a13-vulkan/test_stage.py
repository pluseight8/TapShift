import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile

import assemble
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

    def test_art_pair_is_checked_before_any_output_is_published(self):
        for name in assemble.ART_LIBS:
            (self.root / name).write_bytes(b'wrong architecture')
        with self.assertRaisesRegex(ValueError, 'x86-64'):
            assemble.assemble(self.port, self.root, self.root, self.root, self.result)
        self.assertEqual({p.name for p in self.root.iterdir()}, set(assemble.ART_LIBS))
        self.result.symlink_to(self.root / 'absent')
        with self.assertRaisesRegex(ValueError, 'already exists'):
            assemble.assemble(self.port, self.root, self.root, self.root, self.result)

    def test_unverified_bridge_is_rejected_before_elf_inspection(self):
        self.port.write_bytes(b'wrong bridge')
        with self.assertRaisesRegex(ValueError, 'Unexpected Teto'):
            assemble.check_bridge(self.port, self.root)

    def test_guest_linker_is_pinned_before_running_the_assembler(self):
        linker = self.root / 'bin/arm64/linker64'
        linker.parent.mkdir(parents=True)
        linker.write_bytes(b'unknown guest Bionic')
        with patch.object(assemble.subprocess, 'run') as command:
            with self.assertRaisesRegex(ValueError, 'Unexpected Teto guest linker'):
                assemble.align_guest_dlerror(self.root, self.root)
            command.assert_not_called()
        self.assertEqual(linker.read_bytes(), b'unknown guest Bionic')

    def test_assembly_excludes_adapter_stubs_and_incompatible_vulkan(self):
        prefix = 'teto-a13/system/'
        real = 'lib64/libberberis_arm64_real.so'
        with ZipFile(self.port, 'w') as archive:
            for path in assemble.COMMON:
                archive.writestr(prefix + path, path)
            for i in range(42):
                archive.writestr(prefix + f'lib64/arm64/lib{i}.so', b'guest')
            for path in (assemble.BRIDGE, real, 'lib64/libvk2.so', 'lib64/arm64/libvulkan.so',
                         'lib64/arm64/../unexpected.so', 'lib64/libberberis_proxy_test.so'):
                archive.writestr(prefix + path, b'forbidden')
        with ZipFile(self.port) as archive:
            assemble.stage_guest(archive, self.result)
        files = [p for p in self.result.rglob('*') if p.is_file()]
        self.assertFalse((self.result / assemble.BRIDGE).exists())
        self.assertFalse((self.result / real).exists())
        self.assertTrue(all(path.read_bytes() != b'forbidden' for path in files))
        self.assertTrue((self.result / 'bin/arm64/linker64').stat().st_mode & 0o111)


if __name__ == '__main__':
    unittest.main()
