#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 ]]; then
    printf 'Usage: %s <output.apk>\n' "$0" >&2
    exit 2
fi

: "${ANDROID_HOME:?Use an installed Android SDK with platform android-35 and build-tools 35.0.0.}"
if [[ -z "${JAVA_HOME:-}" ]]; then
    JAVA_HOME=$(dirname -- "$(dirname -- "$(readlink -f -- "$(command -v javac)")")")
fi
export JAVA_HOME
export PATH="$JAVA_HOME/bin:$PATH"
tools="$ANDROID_HOME/build-tools/35.0.0"
jar="$ANDROID_HOME/platforms/android-35/android.jar"
src=$(cd -- "$(dirname -- "$0")" && pwd)
output=$(realpath -m -- "$1")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

mkdir -p "$work/classes" "$work/dex"
"$JAVA_HOME/bin/javac" --release 8 -cp "$jar" -d "$work/classes" "$src/ProbeActivity.java"
"$tools/d8" --min-api 24 --lib "$jar" --output "$work/dex" "$work/classes"/io/github/pluseight8/tapshiftprobe/*.class
"$tools/aapt2" link -I "$jar" --manifest "$src/AndroidManifest.xml" \
    --min-sdk-version 24 --target-sdk-version 35 -o "$work/base.apk"
zip -q -j "$work/base.apk" "$work/dex/classes.dex"
"$tools/zipalign" -f -p 4 "$work/base.apk" "$work/aligned.apk"
"$JAVA_HOME/bin/keytool" -genkeypair -keystore "$work/probe.p12" -storetype PKCS12 \
    -storepass android -keypass android -alias local-probe -keyalg RSA -keysize 2048 \
    -validity 365 -dname 'CN=TapShift Local Graphics Probe' >/dev/null 2>&1
"$tools/apksigner" sign --ks "$work/probe.p12" --ks-pass pass:android --out "$output" "$work/aligned.apk"
printf 'Debug-signed diagnostic APK: %s\n' "$output"
