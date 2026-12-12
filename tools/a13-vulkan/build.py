#!/usr/bin/env python3
"""Build and audit the Teto Vulkan proxy pair for Android 13."""

import argparse
import hashlib
import os
import re
import subprocess
import tempfile
from pathlib import Path


NBS_REVISION = '3d6ed1bcc2f0be54f92cf40458253647e8891176'
TETO_REVISION = 'b58cc4b6143cc4e93f3cf6b62d549616c9c4fcee'
STATE_HEADER = Path('guest_state/arm64/include/berberis/guest_state/guest_state_arch.h')
STATE_SHA256 = '0cc4b1a4f6357f05306e9741a37e23c81d8190dd24bd2fb4fbfcd59dc6f52afd'
BRIDGE_SHA256 = '98f7daba500e15dd6e660ee94b87fd28b940b3f50fa437fadafb094829e13682'
REGISTRY_SHA256 = '8b739be4639e84de793b92325072a1e0c5db57d8f007f2989d9183d86070e58a'
VULKAN = 'libvulkan.so'
VDSO = 'libnative_bridge_vdso.so'
PROXY = 'libberberis_proxy_libvulkan.so'
TABLE = 'trampolines_arm64_to_x86_64-inl.h'
RUNTIME_HEADER = 'berberis/runtime_library/runtime_library.h'
TETO_RUNTIME_HEADER = 'berberis/runtime_primitives/runtime_library.h'
DEFINITION = re.compile(r'^DEFINE_INTERCEPTABLE_STUB_(?:FUNCTION|VARIABLE)\((\w+)\);$')
REGISTRATION = re.compile(r'^  INIT_INTERCEPTABLE_STUB_(?:FUNCTION|VARIABLE)\("libvulkan.so", (\w+)\);$')
TABLE_ENTRY = re.compile(r'^\{"(\w+)",.*\},$', re.MULTILINE)


def output(*argv):
    return subprocess.check_output(argv, text=True, env=os.environ | {'LC_ALL': 'C'})


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def check_revision(path, expected):
    actual = output('git', '-C', path, 'rev-parse', 'HEAD').strip()
    require(actual == expected, f'{path} must be at {expected}, found {actual}')
    subprocess.run(['git', '-C', path, 'diff', '--quiet', 'HEAD', '--'], check=True)


def elf_symbols(path):
    for line in output('readelf', '--dyn-syms', '--wide', path).splitlines():
        fields = line.split()
        if len(fields) >= 8 and fields[0].removesuffix(':').isdigit():
            kind, binding, visibility, section = fields[3:7]
            name = fields[7].split('@')[0]
            yield name, kind, binding, visibility, section


def exports(path, functions_only=False):
    return {name for name, kind, binding, visibility, section in elf_symbols(path)
            if (not functions_only or kind == 'FUNC') and binding in {'GLOBAL', 'WEAK'}
            and visibility in {'DEFAULT', 'PROTECTED'} and section != 'UND'}


def vulkan_exports(path):
    return {name for name in exports(path, functions_only=True) if name.startswith('vk')}


def replace_once(text, old, new):
    require(text.count(old) == 1, f'Unexpected upstream source while looking for {old!r}')
    return text.replace(old, new)


def filter_guest_markers(source, symbols):
    definitions, registrations = set(), set()
    lines = []
    for line in source.splitlines(keepends=True):
        item = line.rstrip('\n')
        for kept, match in ((definitions, DEFINITION.fullmatch(item)),
                            (registrations, REGISTRATION.fullmatch(item))):
            if not match:
                continue
            name = match[1]
            if name in symbols:
                require(name not in kept, f'Duplicate upstream marker {name}')
                kept.add(name)
                lines.append(line)
            break
        else:
            require('INTERCEPTABLE_STUB_' not in item, f'Unrecognized upstream marker {item!r}')
            lines.append(line)
    for kept in (definitions, registrations):
        require(kept == symbols, f'Missing upstream markers: {sorted(symbols - kept)}')
    return ''.join(lines)


def filter_host_table(source, symbols):
    start = 'const KnownTrampoline kKnownTrampolines[] = {\n'
    end = '};  // kKnownTrampolines\n'
    before, remainder = source.split(start, maxsplit=1)
    table, _ = remainder.split(end, maxsplit=1)
    names = TABLE_ENTRY.findall(table)
    require(len(set(names)) == len(names), 'Upstream trampoline names are duplicated')
    kept = {match[1]: match[0] for match in TABLE_ENTRY.finditer(table) if match[1] in symbols}
    require(kept.keys() == symbols, f'Missing upstream trampolines: {sorted(symbols - kept.keys())}')
    entries = '\n'.join(kept[name] for name in sorted(kept))
    return before + start + entries + '\n' + end + '// clang-format on\n'


def generate_host(args, source, directory, symbols):
    (directory / TABLE).write_text(filter_host_table((source / TABLE).read_text(), symbols))
    main = replace_once((source / 'vulkan_trampolines.cc').read_text(), RUNTIME_HEADER,
                        TETO_RUNTIME_HEADER)
    main = replace_once(main, 'extern "C" void InitProxyLibrary',
                        'extern "C" __attribute__((visibility("default"))) void InitProxyLibrary')
    main = replace_once(main, 'sizeof(kKnownVariables) / sizeof(kKnownVariables[0]),\n                 kKnownVariables);',
                        '0,\n                 nullptr);')
    (directory / 'vulkan_trampolines.cc').write_text(main)
    header = replace_once((source / 'vulkan_xml.h').read_text(), RUNTIME_HEADER, TETO_RUNTIME_HEADER)
    (directory / 'vulkan_xml.h').write_text(header)

    with tempfile.TemporaryDirectory(prefix='vulkan-gen-', dir=directory) as tmp:
        stage = Path(tmp)
        (stage / 'go.mod').write_text('module berberis\n\ngo 1.23\n')
        for name in ('gen_vulkan', 'cpp_types', 'vulkan_types', 'vulkan_xml'):
            module = stage if name == 'gen_vulkan' else stage / name
            module.mkdir(exist_ok=True)
            filename = name + '.go'
            (module / filename).write_bytes((source / filename).read_bytes())
        env = os.environ | {'GOTOOLCHAIN': 'local', 'GOTELEMETRY': 'off', 'GOPROXY': 'off',
                            'GOWORK': 'off', 'GOFLAGS': ''}
        subprocess.run([args.go, 'run', '.', '--xml', directory / 'vulkan_xml-inl.h',
                        '--input', args.registry, '--host_arch', 'x86_64', '--guest_arch', 'arm64'],
                       check=True, cwd=stage, env=env)


def build_guest(llvm, nbs, directory, symbols):
    vdso = nbs / 'android_api/vdso'
    source = nbs / 'android_api/libvulkan/stubs_arm64.cc'
    unit = directory / 'vulkan-api33-arm64.cc'
    unit.write_text(filter_guest_markers(source.read_text(), symbols))

    subprocess.run([llvm / 'bin/clang', '--target=aarch64-linux-android33', '-fPIC', '-shared',
                    '-nostdlib', '-Wl,--no-undefined,--exclude-libs,ALL', '-Wl,-soname,linux-vdso.so.1',
                    '-Wl,-z,separate-code,--image-base=0x4000,--hash-style=both,--pack-dyn-relocs=none,--build-id=sha1',
                    '-Wl,-z,max-page-size=16384', vdso / 'vdso_arm64.S', '-o', directory / VDSO],
                   check=True)
    subprocess.run([llvm / 'bin/clang++', '--target=aarch64-linux-android33', '-shared', '-fPIC',
                    '-O2', '-fno-exceptions', '-fno-rtti', '-nostdlib', '-I', vdso / 'include',
                    '-Wl,--no-undefined,--hash-style=both,--pack-dyn-relocs=none,--build-id=sha1',
                    '-Wl,-soname,libvulkan.so,-z,max-page-size=16384,-z,relro,-z,now',
                    unit, directory / VDSO, '-o', directory / VULKAN], check=True)


def proxy_headers(teto, root):
    # Compile against the same ThreadState layout as the runtime and the
    # pinned companion proxies, even when building inside the project tree.
    dest = root / STATE_HEADER
    dest.parent.mkdir(parents=True)
    dest.write_bytes((teto / STATE_HEADER).read_bytes())
    patch = Path(__file__).resolve().with_name('teto-android13.patch')
    subprocess.run(['git', 'apply', f'--include={STATE_HEADER}', patch], cwd=root,
                   env=os.environ | {'GIT_CEILING_DIRECTORIES': str(root.parent)}, check=True)
    require(sha256(dest) == STATE_SHA256, 'Unexpected Android 13 thread layout')
    return root / 'guest_state/arm64/include'


def build_host(args, llvm, directory, symbols):
    source = args.nbs / 'android_api/libvulkan/proxy'
    generate_host(args, source, directory, symbols)
    version_map = directory / 'exports.map'
    version_map.write_text('{\n  global: InitProxyLibrary;\n  local: *;\n};\n')
    headers = proxy_headers(args.teto, directory.parent.parent / 'headers')
    directories = [directory, headers, args.include, source, *sorted(args.teto.glob('*/include')),
                   args.teto / 'guest_state/arm64/include', args.teto / 'guest_abi/arm64/include',
                   *sorted(args.nbs.glob('*/include'))]
    includes = [f'-I{path}' for path in directories]
    subprocess.run([llvm / 'bin/clang++', '--target=x86_64-linux-android33', '-std=c++20',
                    '-DANDROID', '-DNATIVE_BRIDGE_GUEST_ARCH_ARM64', '-DBERBERIS_GUEST_LP64=1',
                    '-DVK_USE_PLATFORM_ANDROID_KHR', '-fno-exceptions', '-fno-rtti', '-fPIC',
                    '-ffunction-sections', '-fdata-sections', '-fvisibility=hidden', *includes,
                    directory / 'vulkan_trampolines.cc', '-O2', '-shared', '-static-libstdc++',
                    '-Wl,--no-undefined,--gc-sections,--exclude-libs,ALL', f'-Wl,-soname,{PROXY}',
                    '-Xlinker', f'--version-script={version_map}', '-o', directory / PROXY,
                    args.a13_loader, args.teto_runtime, '-llog'], check=True)


def audit(llvm, stage, symbols):
    guest = stage / 'guest' / VULKAN
    proxy = stage / 'host' / PROXY
    require(vulkan_exports(guest) == symbols, 'Guest has the wrong Vulkan exports')
    asm = output(llvm / 'bin/llvm-objdump', '-d', '--disassemble-symbols=_ZL17init_stub_libraryv', guest)
    registrations = len(re.findall(r'\b(?:b|bl)\s+0x[0-9a-f]+ <native_bridge_intercept_symbol@plt>', asm))
    require(registrations == 2 * len(symbols), 'Wrong number of ARM64 intercept registrations')
    require(exports(proxy) == {'InitProxyLibrary'}, 'Host proxy has unexpected symbol exports')
    dyn = output('readelf', '-d', '--wide', proxy)
    require(f'Library soname: [{PROXY}]' in dyn, 'Wrong SONAME for host proxy')
    needed = set(re.findall(r'Shared library: \[([^\]]+)\]', dyn))
    require({'libvulkan.so', 'libberberis_arm64.so'} <= needed, 'Missing loader or bridge dependency')
    require('libvk2.so' not in needed, 'Host proxy still depends on Vulkan 1.4 stubs')
    imports = {name for name, _, _, _, section in elf_symbols(proxy)
               if section == 'UND' and name.startswith('vk')}
    require(imports <= symbols, f'Host proxy imports unavailable Vulkan functions: {sorted(imports - symbols)}')
    require({'vkGetInstanceProcAddr', 'vkGetDeviceProcAddr'} <= imports, 'Host proxy misses real loader queries')
    print(f'{len(symbols)} Vulkan functions, {registrations} ARM64 registrations, {len(imports)} direct imports')


def build(args):
    require(not args.output.exists(), f'Output directory already exists: {args.output}')
    check_revision(args.nbs, NBS_REVISION)
    check_revision(args.teto, TETO_REVISION)
    require(sha256(args.teto_runtime) == BRIDGE_SHA256, 'Expected the Android 13 build from build-bridge.sh')
    require(sha256(args.registry) == REGISTRY_SHA256, 'Unexpected vk.xml revision')
    revision = (args.ndk / 'source.properties').read_text()
    require('Pkg.Revision = 29.0.14206865' in revision, 'Android NDK r29 (29.0.14206865) is required')
    llvm = args.ndk / 'toolchains/llvm/prebuilt/linux-x86_64'
    api33 = llvm / 'sysroot/usr/lib'
    symbols = vulkan_exports(args.a13_loader)
    require(len(symbols) == 232, 'Expected 232 public functions in the stock API 33 loader')
    for arch in ('x86_64', 'aarch64'):
        require(vulkan_exports(api33 / f'{arch}-linux-android/33/{VULKAN}') == symbols,
                f'Stock loader does not match the Android 33 NDK {arch} ABI')

    with tempfile.TemporaryDirectory(prefix='a13-vulkan-', dir=args.output.parent) as tmp:
        stage = Path(tmp) / 'result'
        for name in ('host', 'guest'):
            (stage / name).mkdir(parents=True)
        build_guest(llvm, args.nbs, stage / 'guest', symbols)
        build_host(args, llvm, stage / 'host', symbols)
        audit(llvm, stage, symbols)
        (stage / 'vulkan-api33.symbols').write_text(''.join(f'{name}\n' for name in sorted(symbols)))
        paths = (f'host/{PROXY}', f'guest/{VULKAN}', f'guest/{VDSO}', 'vulkan-api33.symbols')
        checksums = ''.join(f'{sha256(stage / path)}  {path}\n' for path in paths)
        (stage / 'SHA256SUMS').write_text(checksums)
        stage.rename(args.output)
    print(checksums, end='')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    inputs = {
        'nbs': 'Pinned AOSP Native Bridge Support checkout',
        'teto': 'Pinned Teto checkout',
        'registry': 'Pinned Vulkan registry vk.xml',
        'include': 'Platform header tree containing vulkan/, vk_video/, android-base/, cutils/ and log/',
        'ndk': 'Android NDK r29 root',
        'go': 'Path to Go executable',
        'a13-loader': 'Genuine x86-64 Android 13 libvulkan.so',
        'teto-runtime': 'Matching x86-64 Teto runtime with SONAME libberberis_arm64.so',
        'output': 'New output directory under an existing parent directory',
    }
    for name, help_text in inputs.items():
        parser.add_argument(f'--{name}', required=True, type=lambda s: Path(s).resolve(), help=help_text)
    try:
        build(parser.parse_args())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{parser.prog}: {error}\n')


if __name__ == '__main__':
    main()
