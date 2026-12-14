"""Exercise the installed selector without root, systemd or a live Waydroid."""

from hashlib import sha256
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from xml.etree import ElementTree


# Run just the read-only function in a private working directory. The real
# entry point always changes to / and requires UID 0 before calling it.
SCRIPT = Path(__file__).with_name('start-session.sh').read_text()
SELECT = SCRIPT.split('waydroid_inputs() {\n', 1)[1].split('\n}', 1)[0]
LOCATIONS = ('/var/lib/waydroid/images', '/etc/waydroid-extra/images',
             '/usr/share/waydroid-extra/images')


class TouchPanelTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        source = SCRIPT.split('direct_panel() {', 1)[1].split("<<'PY'\n", 1)[1]
        self.detector = {}
        exec(source.split('\ntry:\n    if not internal_panel():', 1)[0], self.detector)

    def test_only_one_active_internal_display(self):
        internal = self.root / 'card1-eDP-1/enabled'
        external = self.root / 'card1-HDMI-A-1/enabled'
        internal.parent.mkdir()
        external.parent.mkdir()
        with patch.dict(self.detector, Path=lambda _: self.root):
            for edp, hdmi, expected in [('disabled', 'enabled', False),
                                        ('enabled', 'enabled', False),
                                        ('disabled', 'disabled', False),
                                        ('enabled', 'disabled', True)]:
                internal.write_text(edp)
                external.write_text(hdmi)
                self.assertEqual(self.detector['internal_panel'](), expected)

    def test_requires_direct_i2c_controller_and_all_tracking_axes(self):
        for directory in ['id', 'capabilities', 'device']:
            (self.root / directory).mkdir()
        (self.root / 'device/driver').symlink_to(self.root / 'hid-multitouch')
        (self.root / 'id/bustype').write_text('0018')
        (self.root / 'properties').write_text('2')
        axes = self.root / 'capabilities/abs'
        axes.write_text('3273800000000003')
        direct = self.detector['direct']
        self.assertTrue(direct(self.root))
        for key, invalid in [('properties', '1'), ('id/bustype', '0003')]:
            file = self.root / key
            valid = file.read_text()
            file.write_text(invalid)
            self.assertFalse(direct(self.root))
            file.write_text(valid)
        for bit in (0x2f, 0x35, 0x36, 0x39):
            axes.write_text(f'{0x3273800000000003 & ~(1 << bit):x}')
            self.assertFalse(direct(self.root))

    def test_staged_features_are_bounded_and_covered_by_boot_verification(self):
        (self.root / 'overlay/vendor').mkdir(parents=True)
        (self.root / 'notice').mkdir()
        stage = SCRIPT.split('stage_direct_touch() {', 1)[1].split('\n}', 1)[0]
        detectors = SCRIPT[SCRIPT.index('direct_panel() {'):SCRIPT.index('stage_direct_touch() {')]
        run = ['/usr/bin/bash', '-eu', '-c', detectors +
               'stage() {\n' + stage + '\n}\ndesktop_uid=1000; stage "$1" "$2"',
               'test', str(self.root)]
        self.assertNotEqual(subprocess.run(run + ['../wayland-0']).returncode, 0)
        self.assertFalse((self.root / 'notice/verify.sh').exists())
        subprocess.run(run + ['tapshift-input-0bc1234def'], check=True)
        relative = 'vendor/etc/permissions/tapshift-touch.xml'
        target = self.root / 'overlay' / relative
        self.assertEqual([e.attrib for e in ElementTree.parse(target).getroot()], [
            {'name': 'android.hardware.touchscreen.multitouch'},
            {'name': 'android.hardware.touchscreen.multitouch.distinct'},
        ])
        self.assertEqual(target.stat().st_mode & 0o777, 0o644)
        manifest = (self.root / 'notice/mounted.sha256').read_text()
        self.assertTrue(manifest.endswith('  /var/lib/waydroid/rootfs/' + relative + '\n'))
        subprocess.run(['sha256sum', '--strict', '--quiet', '-c', '-'],
                       input=manifest.replace('/var/lib/waydroid/rootfs/', ''),
                       text=True, cwd=self.root / 'overlay', check=True)
        hook = (self.root / 'notice/verify.sh').read_text()
        subprocess.run(['/usr/bin/bash', '-n'], input=hook, text=True, check=True)
        self.assertIn('direct_panel || exit 1\ntouch_seat || exit 1', hook)
        self.assertIn(' /run/user/1000/tapshift-input-0bc1234def/w run/xdg/wayland-0 ', hook)
        # Match the complete Waydroid mount line. A second relay, a direct
        # compositor socket or another UID must all fail before Android init.
        config = self.root / 'config_session'
        verify = hook[hook.index('grep -Fxq "lxc.mount.entry'):].replace(
            '/var/lib/waydroid/lxc/waydroid/config_session', str(config))
        for source, expected in [('1000/tapshift-input-0bc1234def/w', 0),
                                 ('1001/tapshift-input-0bc1234def/w', 1),
                                 ('1000/tapshift-input-0bc1234dee/w', 1),
                                 ('1000/wayland-0', 1)]:
            config.write_text('lxc.mount.entry = /run/user/' + source +
                              ' run/xdg/wayland-0 none rbind,create=file 0 0\n')
            self.assertEqual(subprocess.run(['bash', '-c', verify]).returncode, expected)


class EntryPointTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.source = self.root / 'launchers'
        self.overlay = self.root / 'overlay'
        self.manifest = self.root / 'notice/mounted.sha256'
        self.manifest.parent.mkdir()
        self.source.mkdir()
        self.id = 'd1' * 32
        self.actions = self.source / 'actions'
        self.names = ['TapShiftPlay', 'TapShiftGame']
        fields = [self.id]
        for name in self.names:
            data = name.encode()
            (self.source / (name + '.apk')).write_bytes(data)
            fields.append(sha256(data).hexdigest())
        self.actions.write_text(''.join(f'{s}\n' for s in fields))

    def stage(self):
        stage = SCRIPT.split('stage_launchers() {', 1)[1].split('\n}', 1)[0]
        # Exercise the actual staging code as the fixture owner. The deployed
        # helper instead requires a root-owned path up to the filesystem root.
        script = '''
die() { echo "$*" >&2; exit 1; }
trusted() { [[ $(realpath -e "$1") == "$1" && $(stat -c %u "$1") == "$EUID" ]]; }
launchers=$PWD/launchers
launch_id=
stage_launchers() {
''' + stage + '''
}
stage_launchers "$PWD"
printf '%s' "$launch_id"
'''
        return subprocess.run(['bash', '-euo', 'pipefail', '-c', script],
                              text=True, cwd=self.root, capture_output=True)

    def test_pair_is_checked_in_the_mounted_image(self):
        result = self.stage()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, self.id)
        lines = self.manifest.read_text().splitlines()
        self.assertEqual(len(lines), 2)
        for name, line in zip(self.names, lines):
            relative = f'system/app/{name}/{name}.apk'
            target = self.overlay / relative
            self.assertEqual(target.stat().st_mode & 0o777, 0o644)
            self.assertEqual(line, sha256(target.read_bytes()).hexdigest() +
                             '  /var/lib/waydroid/rootfs/' + relative)

    def test_installation_without_the_required_pair_is_refused(self):
        self.source.rename(self.root / 'saved')
        result = self.stage()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')
        self.assertFalse(self.manifest.exists())

    def test_incomplete_or_modified_release_is_refused(self):
        valid = self.actions.read_text()
        for bad in [valid[:-1], valid + '\n', valid.upper(), valid.replace('1', '\x00')]:
            self.actions.write_text(bad)
            self.assertNotEqual(self.stage().returncode, 0)
        self.actions.write_text(valid)
        game = self.source / 'TapShiftGame.apk'
        game.rename(self.root / 'saved')
        self.assertNotEqual(self.stage().returncode, 0)
        game.symlink_to(self.root / 'saved')
        self.assertNotEqual(self.stage().returncode, 0)
        game.unlink()
        game.write_bytes(b'changed')
        self.assertNotEqual(self.stage().returncode, 0)


class ImageSelectionTest(unittest.TestCase):
    def setUp(self):
        self.addCleanup(os.umask, os.umask(0o077))
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = self.root / 'var/lib/waydroid/waydroid.cfg'
        self.config.parent.mkdir(parents=True)

    def pair(self, location):
        path = self.root / location[1:]
        path.mkdir(parents=True, exist_ok=True)
        for name in ('system.img', 'vendor.img'):
            (path / name).touch()
        return path

    def check(self, config, expected=None):
        self.config.write_text(config)
        run = subprocess.run(['/usr/bin/bash', '-eu', '-c', SELECT], cwd=self.root,
                             env={'PATH': '/usr/bin'}, capture_output=True, text=True, timeout=5)
        if expected is None:
            self.assertNotEqual(run.returncode, 0)
            self.assertEqual(run.stdout, '')
            self.assertIn('TapShift:', run.stderr)
        else:
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(run.stdout, expected + '\n')

    def test_explicit_config_wins_even_with_three_complete_pairs(self):
        for location in LOCATIONS:
            self.pair(location)
        for location in LOCATIONS:
            self.check(f'[waydroid]\nimages_path = {location}\n[properties]\nimages_path = bad', location)

    def test_legacy_config_uses_initialized_waydroid_default_only(self):
        config = '[waydroid]\narch = x86_64'
        self.check(config)
        self.pair(LOCATIONS[0]).joinpath('vendor.img').unlink()
        self.pair(LOCATIONS[1]).joinpath('system.img').unlink()
        self.check(config)
        self.pair(LOCATIONS[2])
        self.check(config)
        self.pair(LOCATIONS[0])
        self.check(config, LOCATIONS[0])

    def test_render_device_must_be_a_real_drm_node(self):
        self.pair(LOCATIONS[0])
        self.check('[waydroid]\ndrm_device = ', LOCATIONS[0])
        self.check('[waydroid]\n[properties]\ndrm_device = /tmp/bad', LOCATIONS[0])
        self.check('[DEFAULT]\ndrm_device = /dev/dri/renderD128\n[waydroid]')
        for node in ('/dev/null', '/dev/dri/card0', '/dev/dri/renderD128; false',
                     '/dev/dri/../dri/renderD128', '/dev/dri/renderD9999', '$(touch bad)'):
            self.check(f'[waydroid]\ndrm_device = {node}')
        self.assertFalse((self.root / 'bad').exists())

    def test_local_render_device_when_available(self):
        for node in Path('/dev/dri').glob('renderD*'):
            uevent = Path('/sys/class/drm') / node.name / 'device/uevent'
            if uevent.is_file() and 'DRIVER=nvidia' not in uevent.read_text().splitlines():
                self.pair(LOCATIONS[0])
                self.check(f'[waydroid]\ndrm_device = {node}', f'{LOCATIONS[0]} {node}')
                return
        self.skipTest('no supported render device')

    def test_invalid_selection_never_falls_back_or_executes(self):
        self.pair(LOCATIONS[0])
        section = '[waydroid]\nimages_path = '
        for value in (LOCATIONS[1], '', '/tmp/images', '$(touch executed)',
                      '%(other)s', LOCATIONS[0] + '\nimages_path = ' + LOCATIONS[1]):
            self.check(section + value)
        self.check(f'[DEFAULT]\nimages_path={LOCATIONS[0]}\n[waydroid]')
        self.assertFalse((self.root / 'executed').exists())

    def test_config_and_directory_must_not_be_symlinks(self):
        path = self.pair(LOCATIONS[0])
        config = f'[waydroid]\nimages_path={LOCATIONS[0]}'
        self.config.symlink_to('other.cfg')
        self.check(config)
        self.config.unlink()
        path.rename(path.with_name('backup'))
        path.symlink_to('backup')
        self.check(config)

    def test_rejects_writable_paths_symlinks_and_special_files(self):
        path = self.pair(LOCATIONS[0])
        config = f'[waydroid]\nimages_path={LOCATIONS[0]}'
        image = path / 'system.img'
        self.config.touch()
        for node in (self.config, path.parent, path, image):
            mode = node.stat().st_mode
            node.chmod(mode | 0o020)
            self.check(config)
            node.chmod(mode)
        image.unlink()
        image.symlink_to('vendor.img')
        self.check(config)
        image.unlink()
        os.mkfifo(image)
        self.check(config)


if __name__ == '__main__':
    unittest.main()
