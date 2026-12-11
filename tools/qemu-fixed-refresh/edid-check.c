/* SPDX-License-Identifier: GPL-2.0-or-later */
#include "qemu/osdep.h"
#include "hw/display/edid.h"

int main(int argc, char **argv)
{
    unsigned long width, height, refresh;
    uint8_t bytes[1024] = {0};
    size_t size;

    if (argc != 4) {
        return EXIT_FAILURE;
    }

    width = strtoul(argv[1], NULL, 10);
    height = strtoul(argv[2], NULL, 10);
    refresh = strtoul(argv[3], NULL, 10);
    if (!width || !height || width > UINT32_MAX || height > UINT32_MAX ||
        refresh > UINT32_MAX) {
        return EXIT_FAILURE;
    }

    qemu_edid_info info = {
        .prefx = width,
        .prefy = height,
        .refresh_rate = refresh,
#ifdef TAPSHIFT_FIXED_REFRESH
        .preferred_only = refresh != 0,
#endif
    };

#ifdef TAPSHIFT_FIXED_REFRESH
    if (info.preferred_only &&
        !qemu_edid_mode_fits_base(info.refresh_rate, info.prefx, info.prefy)) {
        return EXIT_FAILURE;
    }
#endif

    qemu_edid_generate(bytes, sizeof(bytes), &info);
    size = qemu_edid_size(bytes);
    return size && fwrite(bytes, 1, size, stdout) == size ?
           EXIT_SUCCESS : EXIT_FAILURE;
}
