#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 ]]; then
    printf 'Usage: %s <release binary> <output directory> [fixed-refresh QEMU bundle directory]\n' "$0" >&2
    exit 2
fi

if [[ $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
    printf 'The AppImage build needs an x86_64 Linux host.\n' >&2
    exit 1
fi

dependencies=(sha256sum file unzip)
if [[ -z ${TAPSHIFT_APPIMAGE_INPUTS:-} ]]; then
    dependencies+=(curl)
fi
for command in "${dependencies[@]}"; do
    if ! command -v "$command" >/dev/null; then
        printf 'The AppImage build needs %s.\n' "$command" >&2
        exit 1
    fi
done

assets=$(cd -- "$(dirname -- "$0")" && pwd)
project=$(cd -- "$assets/../.." && pwd)
binary=$(realpath -- "$1")
version_line=$("$binary" --version)
if [[ ! $version_line =~ ^TapShift\ ([0-9]+\.[0-9]+\.[0-9]+([+.-][[:alnum:].+-]+)?)$ ]]; then
    printf 'Expected TapShift version output, got %s\n' "$version_line" >&2
    exit 1
fi
version=${BASH_REMATCH[1]}

SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git -C "$project" log -1 --format=%ct)}
if [[ ! $SOURCE_DATE_EPOCH =~ ^[0-9]+$ ]]; then
    printf 'SOURCE_DATE_EPOCH must be a Unix timestamp.\n' >&2
    exit 1
fi
export SOURCE_DATE_EPOCH
release_date=$(date -u -d "@$SOURCE_DATE_EPOCH" +%F)

qemu_source=TapShift-QEMU-120Hz-source.tar.zst
renderer_bundle=${3:-${TAPSHIFT_QEMU_RENDERER_BUNDLE:-}}
screen_source=TapShift-Guesthouse-screen-source.tar.zst
screen_bundle=${TAPSHIFT_GUESTHOUSE_SCREEN_BUNDLE:-}
if [[ -n "$screen_bundle" ]]; then
    screen_bundle=$(realpath -- "$screen_bundle")
    (cd -- "$screen_bundle" && sha256sum --strict --check SHA256SUMS)
    read -r expected < "$screen_bundle/guesthouse-screen.sha256"
    read -r actual _ < <(sha256sum < "$screen_bundle/guesthouse-screen")
    if [[ $actual != "$expected" ]]; then
        printf 'The Guesthouse viewer failed its SHA-256 check.\n' >&2
        exit 1
    fi
fi
if [[ -n "$renderer_bundle" ]]; then
    bundle=$(realpath -- "$renderer_bundle")
    renderer="$bundle/libvirglrenderer.so.1"
    read -r expected < "$project/src/runtime/arm64/virglrenderer.sha256"
    printf '%s  %s\n' "$expected" "$renderer" | sha256sum --strict --check
    (cd -- "$bundle" && sha256sum --strict --check "$assets/qemu-120-source.sha256")
    # Different zstd versions can encode the same reproducible source tar differently.
    archive_hash=$(zstd -dc -- "$bundle/$qemu_source" | sha256sum)
    if [[ ${archive_hash%% *} != 88d8d7a239667d729256b092a7084ac331a1e17f53d47798b355bab101e4539d ]]; then
        printf 'The QEMU and renderer source tar failed its SHA-256 check.\n' >&2
        exit 1
    fi
    qemu="$bundle/qemu-system-x86_64"
    read -r expected < "$project/src/runtime/arm64/qemu-120.sha256"
    read -r actual _ < <(sha256sum < "$qemu")
    if [[ $actual != "$expected" ]]; then
        printf 'The bundled QEMU failed its SHA-256 check.\n' >&2
        exit 1
    fi
fi

mkdir -p -- "$2"
destination=$(realpath -- "$2")
work=$(mktemp -d -- "$destination/.appimage-build.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT

download() {
    local url=$1 checksum=$2 file=$3
    if [[ -n ${TAPSHIFT_APPIMAGE_INPUTS:-} ]]; then
        # Verify a private copy before executing or unpacking it. Both
        # variants can share the same inputs without another network fetch.
        install -m 600 -- "$TAPSHIFT_APPIMAGE_INPUTS/${file##*/}" "$file"
    else
        curl --disable --fail --location --silent --show-error --retry 3 \
            --retry-all-errors --retry-max-time 240 --connect-timeout 10 \
            --speed-limit 1024 --speed-time 20 --max-time 120 \
            --proto '=https' --proto-redir '=https' --output "$file" "$url"
    fi
    printf '%s  %s\n' "$checksum" "$file" | sha256sum --check
}

# Verify both executables before invoking appimagetool or embedding the runtime.
download https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
    ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 "$work/appimagetool"
download https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d "$work/runtime-x86_64"
chmod 0755 "$work/appimagetool"

id=io.github.pluseight8.TapShift
app="$work/TapShift.AppDir"
desktop="$id.desktop"
icon="usr/share/icons/hicolor/256x256/apps/$id.png"
image=TapShift-x86_64.AppImage
update=(--updateinformation 'gh-releases-zsync|pluseight8|TapShift|latest|TapShift-x86_64.AppImage.zsync')

install -Dm755 "$binary" "$app/usr/bin/tapshift"

# Only the Apache-2.0 adb executable and its full upstream notices are shipped.
# Keep it outside PATH so it never replaces the system client.
download https://dl.google.com/android/repository/platform-tools_r37.0.3-linux.zip \
    214548146cadb2ca3508143d8a1d4be4c59de5bb837253e3ede89ed74cf450d1 "$work/platform-tools.zip"
(
    cd -- "$work"
    unzip -p platform-tools.zip platform-tools/adb > adb
    unzip -p platform-tools.zip platform-tools/NOTICE.txt > NOTICE.txt
    sha256sum --strict --check <<'SHA256SUMS'
7c8042370cb04ad0f6ead179174d8cc52f119ffbcafdefe6db9a4db49b731f95  adb
fc4dab4b68150b16d0ccc6864d965c282f88bec6689689d034dc18befbb99826  NOTICE.txt
SHA256SUMS
    install -Dm755 adb "$app/usr/libexec/tapshift/adb"
    install -Dm644 NOTICE.txt "$app/usr/share/licenses/tapshift/adb/NOTICE.txt"
)

if [[ -n "$screen_bundle" ]]; then
    install -Dm755 "$screen_bundle/guesthouse-screen" "$app/usr/lib/tapshift/screen/guesthouse-screen"
    install -Dm644 "$screen_bundle/guesthouse-screen.sha256" "$app/usr/lib/tapshift/screen/guesthouse-screen.sha256"
    for notice in LICENSE THIRD-PARTY.md; do
        install -Dm644 "$screen_bundle/$notice" "$app/usr/share/licenses/tapshift/guesthouse-screen/$notice"
    done
    install -m644 "$screen_bundle/$screen_source" "$work/$screen_source"
fi
if [[ -n "$renderer_bundle" ]]; then
    install -Dm755 "$renderer" "$app/usr/lib/tapshift/renderer/libvirglrenderer.so.1"
    install -Dm644 "$bundle/VIRGL-COPYING" "$app/usr/share/licenses/tapshift/virglrenderer/COPYING"
    install -m644 "$bundle/$qemu_source" "$work/$qemu_source"
    qemu_dir=qemu
    if [[ $# -eq 3 ]]; then
        image=TapShift-x86_64-120Hz.AppImage
        update=()
        qemu_dir=qemu-120
    fi
    install -Dm755 "$qemu" "$app/usr/lib/tapshift/$qemu_dir/qemu-system-x86_64"
    for notice in COPYING COPYING.LIB LICENSE; do
        install -Dm644 "$bundle/$notice" "$app/usr/share/licenses/tapshift/qemu/$notice"
    done
fi
install -Dm755 "$assets/AppRun" "$app/AppRun"
install -Dm644 "$project/LICENSE" "$app/usr/share/licenses/tapshift/LICENSE"
install -Dm644 "$project/assets/fonts/LICENSE.md" "$app/usr/share/licenses/tapshift/Source-Sans-3-OFL.md"
install -Dm644 "$project/packaging/THIRD-PARTY.txt" "$app/usr/share/licenses/tapshift/THIRD-PARTY.txt"
install -Dm644 "$assets/AppImage-runtime-LICENSE.txt" "$app/usr/share/licenses/tapshift/AppImage-runtime-LICENSE.txt"
install -Dm644 "$assets/libfuse-LGPL-2.1.txt" "$app/usr/share/licenses/tapshift/libfuse-LGPL-2.1.txt"
install -Dm644 "$assets/$id.png" "$app/$icon"
install -d "$app/usr/share/applications" "$app/usr/share/metainfo"
sed "/^Icon=/a X-AppImage-Version=$version" "$assets/$desktop" > "$app/usr/share/applications/$desktop"
sed -e "s/@VERSION@/$version/g" -e "s/@DATE@/$release_date/g" \
    "$assets/$id.metainfo.xml.in" > "$app/usr/share/metainfo/$id.appdata.xml"
ln -s "usr/share/applications/$desktop" "$app/$desktop"
ln -s "$icon" "$app/$id.png"
ln -s "$id.png" "$app/.DirIcon"

find "$app" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +

(
    cd -- "$work"
    ./appimagetool --appimage-extract >/dev/null
    ./squashfs-root/usr/bin/desktop-file-validate "$app/$desktop"
    # appimagetool's optional validator otherwise waits on external project
    # URLs twice per build. Validate the final metadata locally instead.
    if command -v appstreamcli >/dev/null; then
        appstreamcli validate-tree --no-net "$app"
    fi
    ARCH=x86_64 ./squashfs-root/AppRun \
        --no-appstream \
        --runtime-file "$work/runtime-x86_64" --mksquashfs-opt=-no-xattrs \
        --mksquashfs-opt=-processors --mksquashfs-opt=2 \
        "${update[@]}" \
        "$app" "$image"

    # zsync records the AppImage's mtime. Normalize it and regenerate the sidecar.
    touch -d "@$SOURCE_DATE_EPOCH" "$image"
    LC_ALL=C TZ=UTC ./squashfs-root/usr/bin/zsyncmake -u "$image" -o "$image.zsync" "$image"
)

test -s "$work/$image"
test -s "$work/$image.zsync"
mv -f -- "$work/$image" "$work/$image.zsync" "$destination/"
if [[ -n "$screen_bundle" ]]; then
    mv -f -- "$work/$screen_source" "$destination/"
fi
if [[ -n "$renderer_bundle" ]]; then
    mv -f -- "$work/$qemu_source" "$destination/"
fi
