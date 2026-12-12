#!/usr/bin/env python3
"""Reproduce the 22 Android 13 proxy libraries used in the offline Waydroid trial."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import zipfile

from build import PROXY, VULKAN, elf_symbols, output, replace_once, require, sha256, vulkan_exports


PORT_SHA256 = '8a70cd0129ab9a6fedc3c53088ae031e9e3db0797df41e99990463080b085030'
# SHA256SUMS over the 22 libraries from the Waydroid trial, using build.py's host/guest layout.
QA_SHA256 = '070103494d4f23a19732ac34325fdcc0b14898c60350f06c1bba200446a01c45'
PORT_PROXY = re.compile(r'teto-a13/system/lib64/(libberberis_proxy_\w+\.so)')


def verified_port(port):
    # Hash the same bytes we will open. Never extract paths or run tools from the port.
    with port.open('rb') as source:
        data = source.read(7_755_889 + 1)
    require(hashlib.sha256(data).hexdigest() == PORT_SHA256, 'Unexpected Teto A13 archive')
    return zipfile.ZipFile(io.BytesIO(data))


def companions(port, host):
    with verified_port(port) as archive:
        for item in archive.infolist():
            match = PORT_PROXY.fullmatch(item.filename)
            if not match or match[1] == PROXY:
                continue
            # The pinned binaries have just one occurrence, in the DT_NEEDED
            # string table. Equal lengths keep all ELF offsets intact.
            library = replace_once(archive.read(item), b'libvk2.so\0', b'libcxx.so\0')
            with (host / match[1]).open('xb') as dest:
                dest.write(library)
    require(len(list(host.iterdir())) == 20, 'Expected 20 companion proxies')


def verify_reference(root, reference):
    expected = {p.name: p for p in (root / 'host').iterdir()}
    expected[f'guest-{VULKAN}'] = root / 'guest' / VULKAN
    require({p.name for p in reference.glob('*.so')} == expected.keys(),
            'Reference library set differs from the trial')
    for name, path in expected.items():
        original = reference / name
        with original.open('rb') as source:
            require(source.read(path.stat().st_size + 1) == path.read_bytes(),
                    f'Library differs from the trial: {name}')


def audit(root):
    files = sorted(root.glob('*/*.so'))
    require(len(files) == 22, 'Expected 22 libraries')
    manifest = ''.join(f'{sha256(p)}  {p.relative_to(root)}\n' for p in files).encode()
    require(hashlib.sha256(manifest).hexdigest() == QA_SHA256,
            'Libraries do not match the pinned Android 13 trial')

    symbols = vulkan_exports(root / 'guest' / VULKAN)
    require(len(symbols) == 232, 'Unexpected API 33 guest exports')
    for path in (root / 'host').iterdir():
        dynamic = output('readelf', '-dW', path)
        needed = set(re.findall(r'Shared library: \[([^\]]+)\]', dynamic))
        dependency = VULKAN if path.name == PROXY else 'libcxx.so'
        require({'libberberis_arm64.so', dependency} <= needed and 'libvk2.so' not in needed,
                f'Unexpected dependencies in {path.name}')
        imports = {name for name, _, _, _, section in elf_symbols(path)
                   if section == 'UND' and name.startswith('vk')}
        if path.name == PROXY:
            require({'vkGetInstanceProcAddr', 'vkGetDeviceProcAddr'} <= imports <= symbols,
                    'Host proxy requires unavailable Vulkan functions or lacks loader queries')
        else:
            require(not imports, f'Unexpected Vulkan imports in {path.name}')
    (root / 'SHA256SUMS').write_bytes(manifest)


def stage(port, vulkan, destination, reference=None):
    require(not os.path.lexists(destination), f'Output already exists: {destination}')
    with tempfile.TemporaryDirectory(prefix='a13-stage-', dir=destination.parent) as tmp:
        root = Path(tmp) / 'result'
        (root / 'host').mkdir(parents=True)
        (root / 'guest').mkdir()
        companions(port, root / 'host')
        for relative in (Path('host') / PROXY, Path('guest') / VULKAN):
            shutil.copyfile(vulkan / relative, root / relative)
        audit(root)
        if reference is not None:
            verify_reference(root, reference)
        root.rename(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', required=True, type=Path, help='Pinned Teto A13 v1.0.0 ZIP')
    parser.add_argument('--vulkan', required=True, type=Path, help='Output directory of build.py')
    parser.add_argument('--output', required=True, type=Path, help='New directory under an existing parent')
    parser.add_argument('--reference', type=Path, help='Also compare bytes with the original flat QA directory')
    args = parser.parse_args()
    try:
        stage(args.port, args.vulkan, args.output, args.reference)
    except (OSError, ValueError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')
    print(f'22 libraries verified. SHA256SUMS: {QA_SHA256}')
    if args.reference is not None:
        print('22/22 libraries match the original trial byte for byte.')


if __name__ == '__main__':
    main()
