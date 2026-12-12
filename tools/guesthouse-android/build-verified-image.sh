#!/usr/bin/env bash
# Build a fresh, single-slot virtio_x86_64 disk. No host firmware or live
# Android profile is read or written. Inputs must come from a trusted build.
set -euo pipefail
umask 077
export LC_ALL=C

if [[ $# != 6 ]]; then
    echo "Usage: $0 RAW_PARTITIONS OTATOOLS AVB_RSA4096_KEY EFI_DB_KEY EFI_DB_CERT NEW_QCOW2" >&2
    exit 2
fi
recipe=$(dirname -- "$(realpath -e -- "$0")")
parts=$(realpath -e -- "$1")
tools=$(realpath -e -- "$2")
avbkey=$(realpath -e -- "$3")
dbkey=$(realpath -e -- "$4")
cert=$(realpath -e -- "$5")
out=$(realpath -ms -- "$6")
if [[ -e "$out" || -L "$out" ]]; then
    echo "Choose a new QCOW2 file." >&2
    exit 1
fi
avbtool=$(realpath -e -- "${AVBTOOL_PY:?Set AVBTOOL_PY to AOSP avbtool.py}")
unpack=$(realpath -e -- "${UNPACK_BOOTIMG_PY:?Set UNPACK_BOOTIMG_PY to AOSP unpack_bootimg.py}")
ukify=$(realpath -e -- "${UKIFY_PY:?Set UKIFY_PY to the systemd ukify script}")
stub=$(realpath -e -- "${EFI_STUB:?Set EFI_STUB to linuxx64.efi.stub}")
for tool in python3 sfdisk mformat mmd mcopy sbsign sbverify qemu-img mke2fs debugfs e2fsck; do
    command -v "$tool" >/dev/null || { echo "Missing tool: $tool" >&2; exit 1; }
done

stage=$(mktemp -d -- "$(dirname -- "$out")/.tapshift-disk.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
cd -- "$stage"

# The factory layout reserves recovery and vendor_boot. This target boots a
# signed unified kernel image, with no legacy BIOS loader or alternative GRUB.
truncate -s 5G disk.raw
sfdisk --quiet --wipe never --wipe-partitions never disk.raw <<'GPT'
label: gpt
unit: sectors

start=2048,    size=524288,  type=U, name="EFI"
start=526336,  size=8388608, type=L, name="super"
start=8914944, size=2048,    type=L, name="misc"
start=8916992, size=65536,   type=L, name="metadata"
start=8982528, size=102400,  type=L, name="cache"
start=9084928, size=131072,  type=L, name="boot"
start=9216000, size=131072,  type=L, name="recovery"
start=9347072, size=262144,  type=L, name="firmware"
start=9609216, size=32768,   type=L, name="persist"
start=9641984, size=8192,    type=21686148-6449-6E6F-744E-656564454649, name="BIOS"
start=9650176, size=204800,  type=L, name="vendor_boot"
start=9854976, size=128,     type=L, name="vbmeta"
GPT
sfdisk --verify disk.raw
# Read offsets back from the new disk. Never truncate a payload to make it fit.
write_partition() {
    local offset size file=$2
    test -s "$file" && test -f "$file" || { echo "Missing partition: $1" >&2; exit 1; }
    read -r offset size < <(sfdisk --json disk.raw | python3 -c '
import json, sys
table = json.load(sys.stdin)["partitiontable"]
if table["sectorsize"] != 512:
    sys.exit("Unexpected sector size")
part, = (p for p in table["partitions"] if p["name"] == sys.argv[1])
print(part["start"] * 512, part["size"] * 512)' "$1")
    if (( $(stat -Lc %s "$file") > size )); then
        echo "Partition too large: $1" >&2
        exit 1
    fi
    dd if="$file" of=disk.raw bs=1M seek="${offset}B" conv=notrunc,sparse status=none
    cmp -n "$(stat -Lc %s "$file")" -i "$offset":0 disk.raw "$file"
}
for p in boot vendor_boot recovery; do
    cp --reflink=auto -- "$parts/$p.img" "$p.img"
    write_partition "$p" "$p.img"
done
test "$(head -c 8 recovery.img)" = 'ANDROID!'
python3 "$unpack" --boot_img boot.img --out boot >boot.info
python3 "$unpack" --boot_img vendor_boot.img --out vendor >vendor.info
grep -Fxq 'boot image header version: 4' boot.info
grep -Fxq 'vendor boot image header version: 4' vendor.info
# Only forward the reviewed virtio bootconfig. A new board needs a matching
# partition map and a review of its boot parameters before signing.
echo 'a47d8026ab627ad0411cd684bd7ddd56e161c85b9d18e843f5db1c761a35c6aa  vendor/bootconfig' |
    sha256sum --strict --check
mapfile -t board_args <vendor/bootconfig
fragments=(vendor/vendor_ramdisk[0-9]*)
if [[ ${#fragments[@]} != 1 || ${fragments[0]} != vendor/vendor_ramdisk00 || -s vendor/dtb ]]; then
    echo 'Expected a single virtio vendor ramdisk without a device tree.' >&2
    exit 1
fi
"$recipe/build-initramfs.sh" boot/ramdisk vendor/vendor_ramdisk00 "$tools" initrd.cpio
"$recipe/build-verity.sh" "$parts" "$tools" "$avbtool" "$avbkey" signed
(cd signed && sha256sum --strict --check SHA256SUMS)
test "$(stat -c %s signed/super.img)" = 4294967296
write_partition super signed/super.img
write_partition vbmeta signed/vbmeta.img

# Define the UKI's own command line. Boot state and device attestation are
# not set by the build. Bind this kernel and initramfs to the exact vbmeta.
digest=$(<signed/vbmeta.sha256)
test "$digest" = "$(sha256sum <signed/vbmeta.img | cut -d' ' -f1)"
args=(
    binder.impl=rust firmware_class.path=/vendor/firmware/ log_buf_len=4M
    loop.max_part=7 printk.devkmsg=on rw vt.global_cursor_default=0 acpi=nospcr
    console=tty0 8250.nr_uarts=1 "${board_args[@]}"
    androidboot.theme=0 console=ttyS0 androidboot.vbmeta.hash_alg=sha256
    "androidboot.vbmeta.size=$(stat -c %s signed/vbmeta.img)"
    "androidboot.vbmeta.digest=$digest" androidboot.veritymode=enforcing
)
printf '%s\n' "${args[*]}" >cmdline
printf 'NAME=LineageOS\nID=lineageos\nVERSION_ID=17\n' >os-release
: >ukify.conf
python3 "$ukify" build --config ukify.conf --stub "$stub" --linux boot/kernel \
    --initrd initrd.cpio --cmdline @cmdline --os-release @os-release \
    --no-sign-kernel --output unsigned.efi
sbsign --key "$dbkey" --cert "$cert" --output BOOTX64.EFI unsigned.efi
sbverify --cert "$cert" BOOTX64.EFI
truncate -s 256M esp.fat
mformat -i esp.fat -F -v EFI ::
mmd -i esp.fat ::EFI ::EFI/BOOT
mcopy -i esp.fat BOOTX64.EFI ::EFI/BOOT/BOOTX64.EFI
mcopy -i esp.fat ::EFI/BOOT/BOOTX64.EFI - | cmp - BOOTX64.EFI
write_partition EFI esp.fat
truncate -s 16M persist.fat
mformat -i persist.fat -v persist ::
write_partition persist persist.fat

# The virtio policy permits mounting cache but denies guest mke2fs access to
# its block device. Supply an empty ext4 volume with the factory file labels.
truncate -s 50M cache.ext4
mke2fs -q -t ext4 -F -b 4096 -m 0 -I 256 -L cache \
    -O none,has_journal,ext_attr,dir_index,filetype,extent,sparse_super,large_file,huge_file,uninit_bg,dir_nlink,extra_isize \
    cache.ext4
printf 'u:object_r:cache_file:s0\0' >cache.context
for path in / /lost+found; do
    debugfs -w -R "ea_set -f cache.context $path security.selinux" cache.ext4
    debugfs -R "ea_get -f label.readback $path security.selinux" cache.ext4
    cmp cache.context label.readback
    rm -- label.readback
done
e2fsck -fn cache.ext4
write_partition cache cache.ext4

sfdisk --verify disk.raw
qemu-img convert -f raw -O qcow2 disk.raw system.qcow2
qemu-img check -q -f qcow2 system.qcow2
qemu-img compare -q -f raw -F qcow2 disk.raw system.qcow2
chmod 400 system.qcow2
ln -T -- system.qcow2 "$out"
sha256sum "$out"
