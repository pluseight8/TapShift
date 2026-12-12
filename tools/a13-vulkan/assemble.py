#!/usr/bin/env python3
"""Stage a standalone Android 13 x86-64 build input. No installed system is updated."""

import argparse
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import zipfile

from build import BRIDGE_SHA256, VULKAN, elf_symbols, exports, output, require, sha256
from stage import stage, verified_port


ART_LIBS = ('libart.so', 'libnativebridge.so')
DISPATCH = {
    'NativeBridgeGetTrampoline2',
    'NativeBridgeGetTrampolineForFunctionPointer',
    'NativeBridgeIsNativeBridgeFunctionPointer',
}
# The legacy adapter and prebuilt bridge are both excluded. ART owns JNI
# dispatch and the system keeps its own descriptor-checking policy.
BRIDGE = 'lib64/libberberis_arm64.so'
NOTICE_SHA256 = 'c9816e864e70b9717df3e10dc61382dc2f48e434082fc3a8a565b5d409cf463f'
COMMON = (
    'bin/arm64/app_process64', 'bin/arm64/linker64', 'etc/ld.config.arm64.txt',
    'lib64/libberberis_exec_region.so', 'lib64/libcxx.so',
)
GUEST_PATH = re.compile(r'teto-a13/system/(lib64/arm64/[a-zA-Z0-9_+.-]+\.so)')
PORT_LINKER = 'bb1db2f86364b27f918a304e6ab4d82e3979c3465f5cc5e210a9fc9a46c48d45'
API33_LINKER = '61e021ed97c9c847327d7813d1553e77f37f673f1f9a3424bf0090fe6f44be03'


def align_guest_dlerror(system, work):
    """Adapt only the pinned open-source Bionic guest in our unpublished tree."""
    linker = system / 'bin/arm64/linker64'
    require(sha256(linker) == PORT_LINKER, 'Unexpected Teto guest linker')
    ndk = os.environ.get('ANDROID_NDK_HOME')
    require(ndk, 'Set ANDROID_NDK_HOME to the Android NDK r29 directory')
    tools = Path(ndk) / 'toolchains/llvm/prebuilt/linux-x86_64/bin'
    source = Path(__file__).with_name('linker-dlerror.S')
    obj, table = work / 'dlerror.o', work / 'dlerror.bin'
    subprocess.run([tools / 'clang', '--target=aarch64-linux-android33',
                    '-c', source, '-o', obj], check=True)
    subprocess.run([tools / 'llvm-objcopy', '-O', 'binary', '--only-section=.text',
                    obj, table], check=True)
    layout = struct.Struct('<I4s4s')
    records = table.read_bytes()
    require(len(records) == 22 * layout.size, 'Incomplete guest dlerror layout')
    image = bytearray(linker.read_bytes())
    for pos, original, api33 in layout.iter_unpack(records):
        require(image[pos:pos + 4] == original, f'Unexpected guest dlerror layout at {pos:#x}')
        image[pos:pos + 4] = api33
    linker.write_bytes(image)
    require(sha256(linker) == API33_LINKER, 'Unexpected API 33 guest linker')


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


def check_bridge(path, proxies=None):
    require(sha256(path) == BRIDGE_SHA256, 'Unexpected Teto build, check the pinned inputs and toolchain')
    dynamic = output('readelf', '-dW', path)
    require(f'Library soname: [{path.name}]' in dynamic, 'Unexpected bridge SONAME')
    imports = {name for name, _, _, _, section in elf_symbols(path) if section == 'UND'}
    require('android_fdsan_set_error_level' not in imports, 'Bridge must preserve Android fdsan')
    provided = exports(path)
    require('NativeBridgeItf' in provided, 'Missing Native Bridge entry point')
    if proxies is None:
        return
    libraries = sorted(proxies.glob('libberberis_proxy_*.so'))
    require(len(libraries) == 21, 'Expected all 21 host proxies')
    for proxy in libraries:
        required = {name for name, _, binding, _, section in elf_symbols(proxy)
                    if section == 'UND' and binding == 'GLOBAL' and '8berberis' in name}
        require(required <= provided, f'Missing Teto exports for {proxy.name}: {sorted(required - provided)}')


def stage_guest(archive, system):
    sources = {path: 'teto-a13/system/' + path for path in COMMON}
    for name in archive.namelist():
        guest = GUEST_PATH.fullmatch(name)
        if guest and guest[1] != 'lib64/arm64/' + VULKAN:
            sources[guest[1]] = name
    require(len(sources) == len(COMMON) + 42, 'Incomplete Android 13 guest libraries')
    for relative, name in sources.items():
        dest = system / relative
        dest.parent.mkdir(parents=True, exist_ok=True)
        with dest.open('xb') as f:
            f.write(archive.read(name))
        dest.chmod(0o755 if relative.startswith('bin/') else 0o644)


def assemble(port, vulkan, art, bridge, destination):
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
        target = system / BRIDGE
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(bridge / target.name, target)
        check_bridge(target, proxies / 'host')
        with verified_port(port) as archive:
            stage_guest(archive, system)
            for name in ('NOTICE', 'LICENSE.teto'):
                (result / name).write_bytes(archive.read('teto-a13/' + name))
        align_guest_dlerror(system, Path(tmp))
        require(sha256(bridge / 'LICENSE.teto') == sha256(result / 'LICENSE.teto'),
                'Different Teto licenses in source tree and Android port')
        shutil.copyfile(bridge / 'NOTICE.teto', result / 'NOTICE.teto')
        require(sha256(result / 'NOTICE.teto') == NOTICE_SHA256, 'Unexpected Teto notice')
        with (result / 'NOTICE').open('a', encoding='utf-8') as notice:
            notice.write('\nTapShift Android 13 build changes are in teto-android13.patch.\n'
                         'The ARM64 Bionic linker uses Android 13 dlerror fields (linker-dlerror.S).\n'
                         'The prebuilt bridge and RegisterNatives shim are excluded.\n'
                         'See NOTICE.teto and LICENSE.teto for the rebuilt bridge.\n')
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
    parser.add_argument('--bridge', required=True, type=Path, help='Output of build-bridge.sh')
    parser.add_argument('--art', required=True, type=Path,
                        help='Trusted local API 33 build with patched libart.so and libnativebridge.so')
    parser.add_argument('--output', required=True, type=Path, help='New directory under an existing parent')
    args = parser.parse_args()
    try:
        assemble(args.port, args.vulkan, args.art, args.bridge, args.output)
    except (OSError, ValueError, zipfile.BadZipFile, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')


if __name__ == '__main__':
    main()
