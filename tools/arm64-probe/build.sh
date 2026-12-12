#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 ]]; then
    printf 'Usage: %s <output.apk>\n' "$0" >&2
    exit 2
fi

: "${ANDROID_HOME:?Use an installed Android SDK with platform android-35 and build-tools 35.0.0.}"
: "${JAVA_HOME:?Set JAVA_HOME to a JDK.}"
export PATH="$JAVA_HOME/bin:$PATH"
tools="$ANDROID_HOME/build-tools/35.0.0"
jar="$ANDROID_HOME/platforms/android-35/android.jar"
src=$(cd -- "$(dirname -- "$0")" && pwd)
output=$(realpath -m -- "$1")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

mkdir -p "$work/classes" "$work/dex" "$work/lib/arm64-v8a"
lib="$work/lib/arm64-v8a"
if [[ -n ${ANDROID_NDK_HOME:-} ]]; then
    cc="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang"
    flags=(-O2 -Wall -Wextra -Werror -fPIC -fvisibility=hidden -shared -Wl,--no-undefined)
    "$cc" "${flags[@]}" -ffreestanding -fno-stack-protector -nostdlib \
        -Wl,-soname,libtapshift_arm64_probe.so "$src/arm64.c" -o "$lib/libtapshift_arm64_probe.so"
    "$cc" "${flags[@]}" -Wl,-soname,libregistered.so \
        "$src/registered.c" -o "$lib/libregistered.so"
    "$cc" "${flags[@]}" -Wl,-soname,libtapshift_arm64_gles.so \
        "$src/gles.c" -landroid -lEGL -lGLESv2 -o "$lib/libtapshift_arm64_gles.so"
    "$cc" "${flags[@]}" -Wl,-soname,libtapshift_arm64_vulkan.so -DTAPSHIFT_VK_LIBRARY \
        "$src/vulkan.c" "$src/../android-probe/vk_probe.c" -lvulkan -o "$lib/libtapshift_arm64_vulkan.so"
else
    "${CLANG:-clang}" --target=aarch64-linux-android26 -O2 -Wall -Wextra -Werror \
        -ffreestanding -fPIC -fno-stack-protector -c "$src/arm64.c" -o "$work/arm64.o"
    "${LLD:-ld.lld}" -m aarch64linux -shared -soname libtapshift_arm64_probe.so \
        "$work/arm64.o" -o "$lib/libtapshift_arm64_probe.so"
fi
javac --release 8 -cp "$jar" -d "$work/classes" "$src/Arm64Probe.java"
"$tools/d8" --min-api 26 --lib "$jar" --output "$work/dex" \
    "$work/classes/io/github/pluseight8/tapshiftarm64/Arm64Probe.class"
"$tools/aapt2" link -I "$jar" --manifest "$src/AndroidManifest.xml" \
    --min-sdk-version 26 --target-sdk-version 33 -o "$work/base.apk"
(
    cd "$work"
    zip -q -j base.apk dex/classes.dex
    zip -q base.apk lib/arm64-v8a/*.so
)
"$tools/zipalign" -f -p 4 "$work/base.apk" "$work/aligned.apk"
keytool -genkeypair -keystore "$work/probe.p12" -storetype PKCS12 \
    -storepass android -keypass android -alias local-probe -keyalg RSA -keysize 2048 \
    -validity 365 -dname 'CN=TapShift Local ARM64 Probe' >/dev/null 2>&1
"$tools/apksigner" sign --ks "$work/probe.p12" --ks-pass pass:android --out "$output" "$work/aligned.apk"
printf 'ARM64-only diagnostic APK: %s\n' "$output"
