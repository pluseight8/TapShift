#!/usr/bin/env python3
"""Stage a standalone Android 13 x86-64 build input. No installed system is updated."""

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import zipfile

from build import VULKAN, elf_symbols, exports, output, require, sha256
from stage import stage, verified_port


ART_LIBS = ('libart.so', 'libnativebridge.so')
DISPATCH = {
    'NativeBridgeGetTrampoline2',
    'NativeBridgeGetTrampolineForFunctionPointer',
    'NativeBridgeIsNativeBridgeFunctionPointer',
}
# The A13 adapter and libvk2.so must never enter this tree. Use the actual
# bridge under its own SONAME, so libart is the only owner of RegisterNatives.
BRIDGE = 'lib64/libberberis_arm64.so'
BRIDGE_SHA256 = '574998811309753e7e610260cb4749d1bc9899d85b044b0402e4e6487f5446b6'
COMMON = (
    'bin/arm64/app_process64', 'bin/arm64/linker64', 'etc/ld.config.arm64.txt',
    'lib64/libberberis_exec_region.so', 'lib64/libcxx.so',
)
GUEST_PATH = re.compile(r'teto-a13/system/(lib64/arm64/[a-zA-Z0-9_+.-]+\.so)')


def check_art(libdir):
    for name in ART_LIBS:
        path = libdir / name
        with path.open('rb') as binary:
            header = binary.read(20)
        # ELF64 little-endian, ET_DYN, EM_X86_64.
        require(header[:7] == b'\x7fELF\x02\x01\x01' and header[16:] == b'\x03\x00\x3e\x00',
                f'Expected Android x86-64 shared library in {name}')
        dynamic = output('readelf', '-dW', path)
        require(f'Library soname: [{name}]' in dynamic, f'Unexpected SONAME for {name}')
        if name == 'libart.so':
            require('Shared library: [libnativebridge.so]' in dynamic,
                    'libart must link libnativebridge')
            imports = {symbol for symbol, kind, binding, _, section in elf_symbols(path)
                       if section == 'UND' and binding == 'GLOBAL' and kind == 'FUNC'}
            require(DISPATCH <= imports, 'libart lacks typed JNI dispatch')
        else:
            require(DISPATCH <= exports(path, functions_only=True),
                    'libnativebridge lacks typed JNI callbacks')


def stage_bridge(archive, system):
    sources = {path: 'teto-a13/system/' + path for path in COMMON}
    sources[BRIDGE] = 'teto-a13/system/lib64/libberberis_arm64_real.so'
    for name in archive.namelist():
        guest = GUEST_PATH.fullmatch(name)
        if guest and guest[1] != 'lib64/arm64/' + VULKAN:
            sources[guest[1]] = name
    require(len(sources) == len(COMMON) + 1 + 42, 'Incomplete Android 13 guest libraries')
    for relative, name in sources.items():
        dest = system / relative
        dest.parent.mkdir(parents=True, exist_ok=True)
        with dest.open('xb') as f:
            f.write(archive.read(name))
        dest.chmod(0o755 if relative.startswith('bin/') else 0o644)
    require(sha256(system / BRIDGE) == BRIDGE_SHA256, 'Unexpected Teto implementation')


def assemble(port, vulkan, art, destination):
    require(not os.path.lexists(destination), f'Output already exists: {destination}')
    with tempfile.TemporaryDirectory(prefix='a13-art-', dir=destination.parent) as tmp:
        result = Path(tmp) / 'result'
        system = result / 'system'
        libdir = system / 'apex/com.android.art/lib64'
        libdir.mkdir(parents=True)
        for name in ART_LIBS:
            shutil.copyfile(art / name, libdir / name)
        check_art(libdir)

        proxies = Path(tmp) / 'proxies'
        stage(port, vulkan, proxies)
        with verified_port(port) as archive:
            stage_bridge(archive, system)
            for name in ('NOTICE', 'LICENSE.teto'):
                (result / name).write_bytes(archive.read('teto-a13/' + name))
        shutil.copyfile(Path(__file__).resolve().parents[1] / 'a13-art/LICENSE',
                        result / 'LICENSE.art')
        for path in (proxies / 'host').iterdir():
            path.rename(system / 'lib64' / path.name)
        (proxies / 'guest' / VULKAN).rename(system / 'lib64/arm64' / VULKAN)

        files = sorted(path for path in result.rglob('*') if path.is_file())
        for path in result.rglob('*'):
            if path.is_dir():
                path.chmod(0o755)
            elif not path.is_relative_to(system / 'bin'):
                path.chmod(0o644)
        (result / 'SHA256SUMS').write_text(''.join(
            f'{sha256(path)}  {path.relative_to(result)}\n' for path in files), encoding='ascii')
        result.rename(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', required=True, type=Path, help='Pinned Teto A13 v1.0.0 ZIP')
    parser.add_argument('--vulkan', required=True, type=Path, help='Output directory of build.py')
    parser.add_argument('--art', required=True, type=Path,
                        help='Trusted local API 33 build with patched libart.so and libnativebridge.so')
    parser.add_argument('--output', required=True, type=Path, help='New directory under an existing parent')
    args = parser.parse_args()
    try:
        assemble(args.port, args.vulkan, args.art, args.output)
    except (OSError, ValueError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')


if __name__ == '__main__':
    main()
