#!/usr/bin/env bash
# Build the two fixed entry points as an ordinary user. No account keys,
# store APKs or game files are inputs to this build.
set -euo pipefail
umask 077
[[ $# == 1 && $EUID != 0 ]] || { echo 'Usage (unprivileged): build.sh NEW_DIRECTORY' >&2; exit 2; }
: "${ANDROID_HOME:?Use SDK 35 and build-tools 35.0.0.}" "${JAVA_HOME:?Set JAVA_HOME to a JDK.}"
export PATH="$JAVA_HOME/bin:$PATH"
tools=$(realpath -e "$ANDROID_HOME/build-tools/35.0.0")
jar=$(realpath -e "$ANDROID_HOME/platforms/android-35/android.jar")
src=$(cd -- "$(dirname -- "$0")" && pwd)
out=$(realpath -m -- "$1")
[[ ! -e $out && ! -L $out ]] || { echo 'Expected a new directory' >&2; exit 1; }
work=$(mktemp -d -- "$(dirname -- "$out")/.waydroid-launch.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
cd "$work"
mkdir classes dex release
javac --release 11 -Xlint:all -Werror -cp "$jar" -d classes "$src/Open.java"
"$tools/d8" --min-api 33 --lib "$jar" --output dex classes/io/github/pluseight8/tapshift/Open.class

# These are immutable components, replaced as a pair with the OS layer.
# Each build has its own package namespace derived from the signing cert.
# Destroy the build-only signing key instead of shipping a shared test key.
export BUILD_PASS
BUILD_PASS=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
keytool -genkeypair -keystore build.p12 -storetype PKCS12 -storepass:env BUILD_PASS \
    -alias launch -keyalg RSA -keysize 3072 -validity 3650 -dname 'CN=TapShift Waydroid components'
id=$(keytool -exportcert -keystore build.p12 -storepass:env BUILD_PASS -alias launch | sha256sum)
id=${id%% *}
[[ $id =~ ^[0-9a-f]{64}$ ]]
printf '%s\n' "$id" > release/actions
for target in Play Game; do
    # Waydroid writes the package into waydroid.active_apps. There are
    # only 91 bytes available in a writable Android system property.
    package=io.tapshift.${target,,}.c$id
    (( ${#package} < 92 ))
    apk=release/TapShift$target.apk
    mkdir "$target"
    sed "s/android:label=\"TapShift\"/android:label=\"TapShift $target\"/" \
        "$src/AndroidManifest.xml" > "$target/AndroidManifest.xml"
    "$tools/aapt2" link -I "$jar" --manifest "$target/AndroidManifest.xml" \
        --rename-manifest-package "$package" --min-sdk-version 33 --target-sdk-version 35 \
        -o "$target/base.apk"
    zip -q -0 -j "$target/base.apk" dex/classes.dex
    "$tools/zipalign" -P 16 4 "$target/base.apk" "$target/aligned.apk"
    "$tools/apksigner" sign --ks build.p12 --ks-pass env:BUILD_PASS --v4-signing-enabled false \
        --out "$apk" "$target/aligned.apk"
    cert=$("$tools/apksigner" verify --print-certs "$apk")
    grep -Fxq "Signer #1 certificate SHA-256 digest: $id" <<<"$cert"
    "$tools/zipalign" -c -P 16 4 "$apk"
    info=$("$tools/aapt2" dump badging "$apk")
    [[ $info == *"package: name='$package'"* && $info != *"uses-permission:"* ]]
    [[ $info == *"launchable-activity: name='io.github.pluseight8.tapshift.Open'"* ]]
    sha256sum <"$apk" | cut -d' ' -f1 >> release/actions
done
unset BUILD_PASS
mv -T --no-clobber release "$out"
[[ ! -e release ]]
