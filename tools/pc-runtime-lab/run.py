#!/usr/bin/env python3
"""Start a disposable Intel Venus test guest from pinned official images."""

import argparse
import hashlib
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import uuid


SOURCES = {
    'fedora45.qcow2': '50bdc5e70f6a24f540932d15411c1c6ae9fcfa40fb990d876d83c5cc823b2ad0',
    'system.zip': '053552725bf4ae25e2d3f7e6f1947203294aa9d73dc17fe1f3abe646e5d3bd8a',
    'vendor.zip': '91663c337013145208b6c533d7e1fa2a915a9864ddc8fc56966f40cd759648ac',
}
HERE = Path(__file__).resolve().parent


def run(command, **kwargs):
    return subprocess.run(command, check=True, **kwargs)


def verify_images(directory):
    for name, digest in SOURCES.items():
        with (directory / name).open('rb') as image:
            if hashlib.file_digest(image, 'sha256').hexdigest() != digest:
                raise ValueError(f'SHA-256 check failed for {directory / name}')


def build_seed(work, name, port):
    client_key = work / 'client-key'
    host_key = work / 'host-key'
    for key in (client_key, host_key):
        run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', name, '-f', key])
    client_pub = client_key.with_suffix('.pub').read_text().strip()
    host_pub = host_key.with_suffix('.pub').read_text().strip()
    host_private = '\n'.join('    ' + line for line in host_key.read_text().splitlines())
    (work / 'known-hosts').write_text(f'[127.0.0.1]:{port} {host_pub}\n')
    user_data = work / 'user-data'
    meta_data = work / 'meta-data'
    user_data.write_text(f'''#cloud-config
preserve_hostname: true
users:
  - name: tester
    groups: [wheel]
    shell: /bin/bash
    sudo: ['ALL=(ALL) NOPASSWD:ALL']
    ssh_authorized_keys:
      - {client_pub}
ssh_pwauth: false
disable_root: true
ssh_deletekeys: true
ssh_keys:
  ed25519_private: |
{host_private}
  ed25519_public: {host_pub}
write_files:
  - path: /etc/tapshift-lab-id
    content: {name}
''')
    meta_data.write_text(f'instance-id: {name}\n')
    seed = work / 'seed.img'
    with seed.open('wb') as stream:
        stream.truncate(2 * 1024 * 1024)
    run(['mkfs.vfat', '-n', 'CIDATA', seed], stdout=subprocess.DEVNULL)
    run(['mcopy', '-i', seed, user_data, meta_data, '::'])
    user_data.unlink()
    host_key.unlink()


def qemu_command(args, work, name):
    root = args.qemu_root
    qemu = root / 'usr/bin/qemu-system-x86_64'
    base = args.images / 'fedora45.qcow2'
    ovmf = Path('/usr/share/edk2/ovmf')
    code = ovmf / 'OVMF_CODE.fd'
    shutil.copyfile(ovmf / 'OVMF_VARS.fd', work / 'vars.fd')
    run([root / 'usr/bin/qemu-img', 'create', '-q', '-f', 'qcow2', '-F', 'qcow2',
         '-b', base, work / 'guest.qcow2', '24G'])

    return [
        'bwrap', '--die-with-parent', '--new-session', '--unshare-pid',
        '--ro-bind', '/usr', '/usr', '--ro-bind', '/sys', '/sys',
        '--symlink', 'usr/lib64', '/lib64', '--symlink', 'usr/lib', '/lib',
        '--symlink', 'usr/bin', '/bin', '--symlink', 'usr/sbin', '/sbin',
        '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp',
        '--dev-bind', '/dev/kvm', '/dev/kvm', '--dev-bind', args.render_node, args.render_node,
        '--ro-bind', str(Path('/etc/resolv.conf').resolve()), '/etc/resolv.conf',
        '--ro-bind', root, root, '--ro-bind', base, base,
        '--ro-bind', root / 'usr/libexec', '/usr/libexec', '--bind', work, work,
        '--clearenv', '--setenv', 'PATH', '/usr/bin',
        '--setenv', 'LD_LIBRARY_PATH', root / 'usr/lib64',
        '--setenv', 'QEMU_MODULE_DIR', root / 'usr/lib64/qemu',
        '--setenv', 'VK_DRIVER_FILES', '/usr/share/vulkan/icd.d/intel_icd.x86_64.json',
        '--chdir', work, '--', qemu,
        '-name', name, '-machine', 'q35,memory-backend=mem',
        '-object', 'memory-backend-memfd,id=mem,size=4G', '-accel', 'kvm,honor-guest-pat=on',
        '-cpu', 'host', '-smp', '4', '-m', '4096', '-L', root / 'usr/share/qemu',
        '-no-user-config', '-nodefaults', '-boot', 'strict=on',
        '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
        '-drive', 'if=pflash,format=raw,file=vars.fd',
        '-drive', 'file=guest.qcow2,if=virtio,format=qcow2',
        '-drive', 'file=seed.img,if=virtio,format=raw,readonly=on',
        '-display', f'egl-headless,rendernode={args.render_node}',
        '-device', 'virtio-gpu-gl-pci,hostmem=4G,blob=true,venus=true', '-device', 'virtio-rng-pci',
        '-netdev', f'user,id=net0,hostfwd=tcp:127.0.0.1:{args.port}-:22',
        '-device', 'virtio-net-pci,netdev=net0,romfile=', '-serial', 'file:serial.log',
        '-monitor', 'none',
    ]


def wait_for_ssh(ssh, guest):
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        if guest.poll() is not None:
            raise RuntimeError(f'QEMU stopped with exit code {guest.returncode}; see qemu.log')
        try:
            result = subprocess.run([*ssh, 'true'], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                                    timeout=min(8, max(0.1, deadline - time.monotonic())), text=True)
        except subprocess.TimeoutExpired:
            continue
        if result.returncode == 0:
            return
        if 'Host key verification failed' in result.stderr:
            raise RuntimeError(result.stderr.strip())
        time.sleep(1)
    raise RuntimeError('SSH did not become available within 180 seconds; see serial.log')


def test_guest(args, work):
    name = 'tapshift-lab-' + uuid.uuid4().hex[:12]
    build_seed(work, name, args.port)
    ssh_options = [
        '-F', '/dev/null', '-i', work / 'client-key', '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes',
        '-o', 'ConnectTimeout=3', '-o', 'StrictHostKeyChecking=yes',
        '-o', f'UserKnownHostsFile={work / "known-hosts"}', '-o', 'GlobalKnownHostsFile=/dev/null',
    ]
    target = 'tester@127.0.0.1'
    ssh = ['ssh', *ssh_options, '-p', str(args.port), target]
    scp = ['scp', *ssh_options, '-P', str(args.port)]
    script = f'bash lab/guest.sh {name}'
    started = time.monotonic()
    with (work / 'qemu.log').open('wb') as log:
        guest = subprocess.Popen(qemu_command(args, work, name), stdin=subprocess.DEVNULL,
                                 stdout=log, stderr=subprocess.STDOUT)
        connected = False
        try:
            wait_for_ssh(ssh, guest)
            connected = True
            print(f'Fedora SSH ready after {time.monotonic() - started:.1f} s', flush=True)
            run([*ssh, 'mkdir -m 700 lab'], timeout=15)
            run([*scp, HERE / 'guest.sh', HERE.parent / 'android-probe/vk_probe.c',
                 args.images / 'system.zip', args.images / 'vendor.zip',
                 f'{target}:lab/'], timeout=300)
            if args.tapshift:
                run([*scp, args.tapshift, f'{target}:lab/tapshift'], timeout=90)
                run([*ssh, 'chmod 700 lab/tapshift'], timeout=15)
            with (work / 'setup.log').open('wb') as setup:
                run([*ssh, script + ' setup'], stdout=setup, stderr=subprocess.STDOUT, timeout=900)
            session_start = time.monotonic()
            run([*ssh, script + (' start tapshift' if args.tapshift else ' start')], timeout=130)
            print(f'Android boot completed in {time.monotonic() - session_start:.1f} s in startup phase; '
                  f'{time.monotonic() - started:.1f} s since QEMU start', flush=True)
            result = subprocess.run([*ssh, script + ' probe'], stdin=subprocess.DEVNULL,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                    text=True, timeout=30)
            print(result.stdout, end='', flush=True)
            (work / 'vulkan.log').write_text(result.stdout)
            result.check_returncode()
            if (not re.search(r'^device=Virtio-GPU Venus \(Intel', result.stdout, re.MULTILINE)
                    or 'readback=4096 bytes match vkCmdFillBuffer pattern' not in result.stdout):
                raise RuntimeError('Vulkan readback did not confirm an Intel Venus device')
            if args.tapshift:
                run([*ssh, script + ' tapshift'], timeout=120)
        finally:
            if connected:
                with (work / 'android.log').open('wb') as logs:
                    for phase in ('logs', 'stop'):
                        try:
                            subprocess.run([*ssh, f'{script} {phase}'], stdout=logs,
                                           stderr=subprocess.STDOUT, timeout=10)
                        except subprocess.TimeoutExpired:
                            print(f'Guest maintenance phase timed out: {phase}', file=sys.stderr, flush=True)
            try:
                if guest.wait(timeout=30 if connected else 0) == 0:
                    print('Fedora guest powered off', flush=True)
            except subprocess.TimeoutExpired:
                print('Fedora guest did not power off in time; terminating QEMU', file=sys.stderr, flush=True)
                guest.terminate()
                try:
                    guest.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    guest.kill()
                    guest.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--images', type=Path, required=True, help='directory with the three pinned official images')
    parser.add_argument('--qemu-root', type=Path, required=True, help='extracted trusted Fedora QEMU package root')
    parser.add_argument('--render-node', type=Path, default=Path('/dev/dri/renderD128'))
    parser.add_argument('--port', type=int, default=44277, help='loopback-only guest SSH port')
    parser.add_argument('--tapshift', type=Path, help='optional TapShift Linux executable to test inside the guest')
    args = parser.parse_args()
    if platform.system() != 'Linux' or platform.machine() != 'x86_64':
        parser.error('the lab requires x86-64 Linux')
    if not 1024 <= args.port <= 65535:
        parser.error('--port must be between 1024 and 65535')
    for field in ('images', 'qemu_root', 'render_node', 'tapshift'):
        value = getattr(args, field)
        if value is not None:
            setattr(args, field, value.resolve(strict=True))
    if args.render_node.parent != Path('/dev/dri') or not args.render_node.name.startswith('renderD'):
        parser.error('--render-node must be a DRM render device under /dev/dri')
    for dependency in ('bwrap', 'ssh', 'ssh-keygen', 'scp', 'mkfs.vfat', 'mcopy'):
        if not shutil.which(dependency):
            parser.error(f'required host command is unavailable: {dependency}')
    verify_images(args.images)
    work = Path(tempfile.mkdtemp(prefix='tapshift-pc-lab.', dir='/var/tmp'))
    print(f'Private guest overlay and logs: {work}', flush=True)
    try:
        test_guest(args, work)
    finally:
        for name in ('client-key', 'host-key', 'seed.img', 'user-data'):
            (work / name).unlink(missing_ok=True)


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f'PC runtime lab failed: {error}', file=sys.stderr)
        sys.exit(1)
