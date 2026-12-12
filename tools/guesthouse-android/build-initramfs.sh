#!/usr/bin/env bash
# Assemble the first-stage ramdisk for the single-slot Guesthouse virtio_x86_64 guest.
# The resulting initramfs must be covered by the EFI signature together with the kernel.
set -euo pipefail
umask 077
export LC_ALL=C

if [[ $# != 4 ]]; then
    echo "Usage: $0 RAMDISK_LZ4 VENDOR_RAMDISK_LZ4 OTATOOLS NEW_OUTPUT_FILE" >&2
    exit 2
fi
boot=$(realpath -e -- "$1")
vendor=$(realpath -e -- "$2")
tools=$(realpath -e -- "$3")
out=$(realpath -m -s -- "$4")
if [[ ! -f "$boot" || ! -f "$vendor" || ! -x "$tools/bin/lz4" ]]; then
    echo "Expected two LZ4 ramdisk files and OTATOOLS/bin/lz4." >&2
    exit 1
fi
if [[ -e "$out" || -L "$out" ]]; then
    echo "Choose a new file for the initramfs." >&2
    exit 1
fi
epoch=${SOURCE_DATE_EPOCH-0}
if [[ ! "$epoch" =~ ^[0-9]{1,10}$ ]] || (( 10#$epoch > 4294967295 )); then
    echo "SOURCE_DATE_EPOCH must fit the unsigned 32-bit newc timestamp." >&2
    exit 1
fi

stage=$(mktemp -d -- "$(dirname -- "$out")/.tapshift-initramfs.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
cd -- "$stage"

# The EFI boot path cannot rely on concatenated LZ4 streams. Keep each newc
# archive intact, including its trailer. Only NUL padding may follow it.
unpack() {
    local name=$1 source=$2
    if ! LD_LIBRARY_PATH="$tools/lib64" "$tools/bin/lz4" -dc "$source" > "$name.cpio"; then
        echo "Cannot decompress the $name ramdisk." >&2
        exit 1
    fi
    {
        # GNU cpio can skip junk and still exit successfully.
        if ! cpio --quiet -itv -H newc -C 4 --numeric-uid-gid > "$name.list" 2> cpio.log ||
           [[ -s cpio.log ]]; then
            cat cpio.log >&2
            exit 1
        fi
        if [[ $(tr -d '\000' | wc -c) != 0 ]]; then
            echo "Unexpected data after the $name archive." >&2
            exit 1
        fi
    } < "$name.cpio"
}
unpack boot "$boot"
unpack vendor "$vendor"

# Check the member name, not a trailing symlink target. GNU cpio -tv prints
# two device numbers instead of a size for block and character devices.
if ! awk '
    { path = $1 ~ /^[bc]/ ? $10 : $9 }
    path == "init" {
        if (FILENAME != "boot.list" || $1 !~ /^-/ || $2 != 1) exit 1
        init++
    }
    (path == "system" || path == "system/etc") && $1 !~ /^d/ { exit 1 }
    path == "system/etc/fstab.virtio" {
        if (FILENAME != "vendor.list" || $1 !~ /^-/ || $2 != 1) exit 1
        fstab++
    }
    END { if (init != 1 || fstab != 1) exit 1 }
' boot.list vendor.list; then
    echo "Expected one boot init and one vendor system/etc/fstab.virtio." >&2
    exit 1
fi

# No archive paths are extracted into the build directory.
fstab=system/etc/fstab.virtio
mkdir -p system/etc
# Pin the complete Guesthouse fstab before editing it. The logical rows do
# not cover the separate userdata disk, its encryption keys, cache or persist.
cpio --quiet -i --to-stdout "$fstab" < vendor.cpio > vendor.fstab
if ! echo '98b0c4d968d8b24abf51a415b321a05dad2329ea30624d2957dbe17055838a52  vendor.fstab' |
    sha256sum --strict --check --status; then
    echo "Unexpected vendor fstab.virtio. Review the guest partition and encryption settings." >&2
    exit 1
fi

# Match both filesystem alternatives for every partition. A duplicate,
# missing or changed row must never leave an unverified fallback.
awk '
    BEGIN {
        split("odm product system system_dlkm system_ext vendor vendor_dlkm", parts)
        for (i in parts) {
            p = parts[i]
            name[p] = mount["/" p] = 1
            base = p " /" p " "
            ext4 = p ~ /_dlkm$/ ? "noatime,ro,errors=panic" : "noatime,ro"
            erofs = p ~ /_dlkm$/ ? "ro" : "noatime,ro"
            expected[base "ext4 " ext4 " logical,first_stage_mount"] = 1
            expected[base "erofs " erofs " logical,first_stage_mount"] = 1
        }
    }
    $0 in expected {
        delete expected[$0]
        print $0 ",avb=vbmeta"
        next
    }
    NF && $1 !~ /^#/ && ($1 in name || $2 in mount || $5 ~ /(^|,)logical(,|$)/) {
        print "Unexpected logical mount in fstab.virtio at line " NR > "/dev/stderr"
        exit 1
    }
    { print }
    END {
        for (row in expected) {
            print "Missing fstab.virtio entry: " row > "/dev/stderr"
            exit 1
        }
    }
' vendor.fstab > "$fstab"

chmod 644 "$fstab"
touch -d "@$epoch" "$fstab"
printf '%s\n' "$fstab" | cpio --quiet --reproducible --owner 0:0 -o -H newc > override.cpio
cat boot.cpio vendor.cpio override.cpio > initrd.cpio
ln -T -- initrd.cpio "$out"
