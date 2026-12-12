#!/usr/bin/env bash
# Build the read-only payload for the single-slot Guesthouse virtio_x86_64 target.
# Only use an authorized, pristine Android build. Never edit a deployed disk.
set -euo pipefail
umask 077

if [[ $# != 5 ]]; then
    echo "Usage: $0 RAW_PARTITIONS OTATOOLS AVBTOOL_PY AVB_RSA4096_KEY NEW_OUTPUT" >&2
    exit 2
fi
parts=$(realpath -e -- "$1")
tools=$(realpath -e -- "$2")
avbtool=$(realpath -e -- "$3")
key=$(realpath -e -- "$4")
out=$(realpath -m -s -- "$5")
if [[ -e "$out" || -L "$out" ]]; then
    echo "Choose a new directory for the signed images." >&2
    exit 1
fi
for tool in "$tools/bin/lpmake" "$tools/bin/lpunpack" openssl python3 debugfs e2fsck dumpe2fs; do
    command -v "$tool" >/dev/null || { echo "Missing tool: $tool" >&2; exit 1; }
done

stage=$(mktemp -d -- "$(dirname -- "$out")/.tapshift-verity.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
mkdir "$stage"/{images,check,result}
partitions=(odm product system system_dlkm system_ext vendor vendor_dlkm)
descriptors=()
layout=()
avb() { python3 "$avbtool" "$@"; }
for name in "${partitions[@]}"; do
    input=$parts/$name.img
    file=$stage/images/$name.img
    test -f "$input"
    cp --reflink=auto -- "$input" "$file"
    # Refuse sparse files in Android's transport format, existing footers and
    # leftover tree data even if avbtool cannot parse a damaged footer.
    size=$(LC_ALL=C dumpe2fs -h "$file" | awk '
        /^Block count:/ { blocks=$3 }
        /^Block size:/ { bytes=$3 }
        END { printf "%.0f", blocks*bytes }')
    if [[ "$size" = 0 || "$size" != "$(stat -c %s "$file")" ]]; then
        echo "Expected a new raw partition without an AVB footer: $name" >&2
        exit 1
    fi
    e2fsck -fn "$file"
    chmod u+w "$file"
done

# Check the copies that will be sealed. debugfs can return zero even when
# the requested file does not exist. Pin the exact output of the source patches.
check_config() {
    local digest
    digest=$(debugfs -R "cat $2" "$stage/images/$1.img" 2>/dev/null | sha256sum)
    if [[ ${digest%% *} != "$3" ]]; then
        echo "Unexpected $2. Apply $4 and rebuild $1.img." >&2
        exit 1
    fi
}
check_config system /system/etc/init/surfaceflinger.rc \
    5a712397ae8ca5f74b9eab2208ab89cde3ee78815aff9c806c16ac05aa8537e1 surfaceflinger-graphics-ready.patch
check_config vendor /etc/init/hw/init.virt.rc \
    03ae3f704da9d6525260733a0da8e6e5a9e71f811545f7b2e049f302a32cb113 virt-common-firmware-path.patch
check_config vendor /etc/ueventd.virt.rc \
    f5a2780fdcb92439361e81ce144eeb12adf2021eb8df2ecc3f40028460d6b7ab virt-common-firmware-path.patch

for name in "${partitions[@]}"; do
    input=$parts/$name.img
    file=$stage/images/$name.img
    avb add_hashtree_footer --image "$file" --partition_name "$name" \
        --hash_algorithm sha256 --do_not_generate_fec --do_not_use_ab
    cmp -n "$(stat -Lc %s "$input")" "$input" "$file"
    descriptors+=(--include_descriptors_from_image "$file")
    layout+=(--partition "$name:readonly:$(stat -c %s "$file")" --image "$name=$file")
done

vbmeta=$stage/images/vbmeta.img
avb make_vbmeta_image --output "$vbmeta" --algorithm SHA256_RSA4096 \
    --key "$key" "${descriptors[@]}"
test "$(stat -c %s "$vbmeta")" -le 65536
openssl pkey -in "$key" -pubout -out "$stage/public.pem"
avb verify_image --key "$stage/public.pem" --image "$vbmeta"
avb calculate_vbmeta_digest --hash_algorithm sha256 --image "$vbmeta" > "$stage/result/vbmeta.sha256"

# The 4 GiB super partition contains exactly the seven logical files above.
LD_LIBRARY_PATH="$tools/lib64" "$tools/bin/lpmake" --device-size 4294967296 \
    --metadata-size 65536 --metadata-slots 2 --force-full-image \
    --output "$stage/result/super.img" "${layout[@]}"
LD_LIBRARY_PATH="$tools/lib64" "$tools/bin/lpunpack" "$stage/result/super.img" "$stage/check"
for name in "${partitions[@]}"; do
    cmp "$stage/images/$name.img" "$stage/check/$name.img"
done
mv -- "$vbmeta" "$stage/result/vbmeta.img"
(cd "$stage/result" && sha256sum super.img vbmeta.img vbmeta.sha256 > SHA256SUMS)
mv -T -n -- "$stage/result" "$out"
test ! -e "$stage/result"
