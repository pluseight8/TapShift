#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Compile the x86-64 side of Teto for Android 13 without writing to the input trees.
set -euo pipefail
export LC_ALL=C PYTHONDONTWRITEBYTECODE=1
if [[ $# != 4 ]]; then
    echo 'Usage: build-bridge.sh <teto> <native_bridge_support> <teto-a13.zip> <new-output-dir>' >&2
    exit 2
fi
: "${ANDROID_HOME_33:?AOSP android-13.0.0_r75 source tree}"
: "${ANDROID_LIBS_33:?Android 13 x86-64 system shared libraries}"
: "${ANDROID_NDK_HOME:?Android NDK r29}"
: "${HOST_LIBS:?Linux x86-64 AOSP host liblog.so and libc++.so}"
: "${CXX_HEADERS:?platform-config and platform-libcxx from clang-r584948}"
jobs=${JOBS:-2}
[[ $jobs =~ ^[1-9][0-9]*$ ]] || { echo 'JOBS must be positive' >&2; exit 2; }
here=$(cd -- "$(dirname -- "$0")" && pwd)
ndk=$(realpath -e -- "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin")
android=$(realpath -e -- "$ANDROID_HOME_33")
libs=$(realpath -e -- "$ANDROID_LIBS_33")
headers=$(realpath -e -- "$CXX_HEADERS")
host=$(realpath -e -- "$HOST_LIBS")
[[ ! -e $4 && ! -L $4 ]] || { echo 'Output already exists' >&2; exit 1; }
dest=$(realpath -m -- "$4")
out=$(mktemp -d -- "$(dirname -- "$dest")/.teto-XXXXXXXX")
trap 'rm -rf -- "$out"' EXIT
mkdir "$out"/{src,nbs,obj,result}
export TMPDIR="$out/obj"
python3 -B - "$here" "$out" "$1" "$2" "$3" <<'PY'
from pathlib import Path
import subprocess
import sys
sys.path.insert(0, sys.argv[1])
from build import NBS_REVISION, TETO_REVISION, check_revision
from stage import verified_port

out, teto, nbs, port = map(Path, sys.argv[2:])
for source, revision, dest, dirs in (
    (teto, TETO_REVISION, 'src', []),
    (nbs, NBS_REVISION, 'nbs', ['android_api/linker/include', 'guest_state/include',
                               'guest_state_accessor/include']),
):
    check_revision(source, revision)
    archive = out / (dest + '.tar')
    subprocess.run(['git', '-C', source, 'archive', '-o', archive, revision, *dirs], check=True)
    subprocess.run(['tar', '-xf', archive, '-C', out / dest], check=True)
with verified_port(port) as archive:
    (out / 'libcxx.so').write_bytes(archive.read('teto-a13/system/lib64/libcxx.so'))
PY
# NDK headers don't describe the platform's private TLS layout. Never
# silently substitute a newer bionic or expose the full private include tree.
(
    cd "$android/bionic/libc"
    sha256sum --strict --quiet -c <<'HASHES'
8703298cace51af47f32204366d6e588b8772bb8d6413cdb5be44cdf9d7d2305  platform/bionic/tls_defines.h
fbfe6fb4daf617870a37f37d72ed112c77e36572bc4c52de2a1fca2181b8ba07  private/CFIShadow.h
01b23741b59009da0520240e97b2dacd34b3eca28484a5188f027fb2aeab4888  private/bionic_constants.h
59eba40a16df322e63b18a431f4014de29b005185af069652fc429e537fbced8  private/bionic_tls.h
a304c40b0731fc187f6694403755ffbf06a6301630d5686aef97de29ee72b9d3  include/sys/user.h
HASHES
    mkdir -p "$out/include/sys"
    cp include/sys/user.h "$out/include/sys"
)
cd "$out/src"
# A normal output directory can be inside the TapShift checkout. In that case
# git apply must not interpret our temporary files as a subdirectory of it.
GIT_CEILING_DIRECTORIES="$out" git apply "$here/teto-android13.patch"
sha256sum --strict --quiet -c <<'HASHES'
ef3428f8761920398373dcb89d3400b9ff86e042b9fc8c5ebda3badf504731b6  guest_os_primitives/guest_thread.cc
0cc4b1a4f6357f05306e9741a37e23c81d8190dd24bd2fb4fbfcd59dc6f52afd  guest_state/arm64/include/berberis/guest_state/guest_state_arch.h
b3a1430d6c355e4217c177400c707418d96712f402a0736394dd7fb14404a8df  intrinsics/include/berberis/intrinsics/intrinsics_args.h
59eeed71a71b57ca26c82f3c290665cb28dfb0c88aa931cc49300ed865eb775e  kernel_api/arm64/ptrace_regset.cc
9ad99f6222c77fb92106323cf461e936a3b45adc4fc57299a63bdce20839ad6c  native_bridge/native_bridge.cc
HASHES
bash "$here/bridge-codegen.sh" "$out" "$android" "$headers" "$host"
flags=(-DANDROID -std=c++20 -fPIC -O2 -fno-exceptions -fno-rtti -DNDEBUG
       -DBERBERIS_GUEST_LP64=1 -DNATIVE_BRIDGE_GUEST_ARCH_ARM64
       -D_GNU_SOURCE -msse4.2 -mcx16 -fno-strict-aliasing -ffunction-sections
       -fdata-sections -fstack-protector-strong -fvisibility-inlines-hidden
       -Wno-deprecated-anon-enum-enum-conversion -Wno-vla-cxx-extension
       "-ffile-prefix-map=$out=." "-ffile-prefix-map=$android=android"
       "-ffile-prefix-map=$headers=libcxx" "-ffile-prefix-map=$ndk/..=llvm"
       -nostdinc++ -isystem "$headers/platform-config" -isystem "$headers/platform-libcxx"
       -I"$android"/system/{core/libcutils,libprocinfo,libbase,logging/liblog}/include
       -I"$android/libnativehelper/include_jni" -I"$android"/bionic/libc{,/platform}
       -I../include -I../gen -I../nbs/{android_api/linker,guest_state,guest_state_accessor}/include
       -I. -Inative_bridge -Iguest_loader -Iguest_os_primitives -Iguest_os_primitives/arm64
       -Ikernel_api -Ikernel_api/arm64 -Iheavy_optimizer/arm64 -Ilite_translator
       -Iandroid_api/digitalis_extra_proxy/include -Icode_gen_lib/{arm64_to_all,all_to_x86_64}/include
       -Iintrinsics/{arm64_to_all,all_to_x86_32_or_x86_64,all_to_x86_64,riscv64_to_x86_64,riscv64_to_all}/include)
for dir in */include */arm64/include */arm64_to_x86_64/include */x86_64/include; do
    if [[ -d $dir ]]; then flags+=("-I$dir"); fi
done
# Each process receives the same argv array. Only the heavy optimizer needs
# gen-host to precede the ARM64 include directories.
export compiler="$ndk/x86_64-linux-android33-clang++"
xargs -P "$jobs" -n1 bash -ec '
    unit=${!#}
    include=()
    if [[ $unit == heavy_optimizer/arm64/* ]]; then include=(-I../gen-host); fi
    exec "$compiler" "${include[@]}" "${@:1:$#-1}" -c "$unit" -o "../obj/${unit//\//_}.o"
' compile "${flags[@]}" < "$here/bridge-sources.txt"
objects=()
while read -r unit; do objects+=("../obj/${unit//\//_}.o"); done < "$here/bridge-sources.txt"
name=libberberis_arm64.so
"$compiler" -shared -nostdlib++ -o "$out/result/$name" "${objects[@]}" \
    -Wl,-z,now,-z,relro,-z,noexecstack,--no-undefined,--build-id=sha1,-soname,"$name",--gc-sections,--icf=safe \
    -L.. -L"$libs" -Wl,--as-needed -lbase -llog -ldl_android -lcxx -lm -ldl -lc
cp LICENSE "$out/result/LICENSE.teto"
cp NOTICE "$out/result/NOTICE.teto"
cd "$out/result"
"$ndk/llvm-strip" --strip-unneeded "$name"
sha256sum "$name"
python3 -B - "$here" "$name" <<'PY'
from pathlib import Path
import sys
sys.path.insert(0, sys.argv[1])
from assemble import check_bridge

check_bridge(Path(sys.argv[2]))
PY
mv -T -- "$out/result" "$dest"
