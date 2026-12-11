# Фиксированный режим VirtIO-GPU для Android

Патч добавляет параметр `fixed-refresh-rate` в миллигерцах. При ненулевом значении выбранный режим становится единственным в EDID. Требуется один выход и тайминг, который можно записать в базовый блок EDID. Нулевое значение сохраняет штатные режимы QEMU. Патч сохраняет лицензионные условия GPLv2 и уведомления об авторских правах в исходниках QEMU. Проверочная программа распространяется по GPL-2.0-or-later. [Лицензия QEMU](https://gitlab.com/qemu-project/qemu/-/blob/v11.1.3/COPYING) · [Патчи Guesthouse](https://github.com/ruxnlabs/guesthouse/tree/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/qemu)

## Сборка для поставки

На Linux x86‑64 с rootless Podman и `zstd` выполните `bash tools/qemu-fixed-refresh/build-release.sh /путь/к/выходу`. Рецепт собирает QEMU и virglrenderer для подписанного Guesthouse 0.19.1 и проверяет их SHA‑256. Ubuntu 24.04 закреплена на снимке `20261211T070000Z`. Podman собирает компоненты без сети, с частным SELinux-контекстом каталога сборки. [Сведения об исходниках](SOURCES.md) · [Документация снимков Ubuntu](https://ubuntu.com/server/docs/how-to/software/snapshot-service/)

Выходной каталог содержит `qemu-system-x86_64`, `libvirglrenderer.so.1`, их лицензии и архив `TapShift-QEMU-120Hz-source.tar.zst`. Для обычного AppImage передайте этот каталог как `TAPSHIFT_QEMU_RENDERER_BUNDLE`. Для AppImage на 120 Гц передайте его третьим аргументом `packaging/linux/build-appimage.sh`. Для повторной сборки передайте распакованный архив вторым аргументом `build-release.sh`.

## Сборка для испытаний на Fedora

Рецепт рассчитан на окружение сборки Fedora 45 x86‑64. Для него нужны Bash, GCC для C и C++, Git, curl, Make, Meson, Ninja, Python с pip, setuptools, wheel и PyYAML, pkg-config и пакеты разработки GLib, pixman, zlib, libseccomp, libslirp, libfdt, libusb, liburing, libepoxy, libgbm, libdrm и PipeWire. Для проверки EDID нужен `edid-decode`. `TAPSHIFT_FEDORA_SDK` может указывать на подготовленный префикс Fedora с каталогами `include` и `lib64`. По умолчанию используется `/usr`.

```bash
set -euo pipefail
recipe="$(git rev-parse --show-toplevel)/tools/qemu-fixed-refresh"
work="$(mktemp -d)"
sdk="${TAPSHIFT_FEDORA_SDK:-/usr}"
ruxn=c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7
cd "$work"
curl --disable -fLSs -o qemu.tar.xz https://download.qemu.org/qemu-11.1.3.tar.xz
for patch in qemu-gpupv.patch qemu-host-loopback.patch; do
    curl --disable -fLSs -o "$patch" "https://raw.githubusercontent.com/ruxnlabs/guesthouse/$ruxn/qemu/$patch"
done
sha256sum --check <<'EOF'
5a8289c7940dc77d3873c81a6c29ba3afe1446fc9d36e77fa1658cdbecb84b22  qemu.tar.xz
7e95bd7bdf1840752490fb0062fdc546c34f663bdbb12f09e679b8541384bbcb  qemu-gpupv.patch
78594cebe637f6f3b5dfae9b54b3c54cd8d8693d345c7bd1c9c9559113d2302f  qemu-host-loopback.patch
EOF
tar -xJf qemu.tar.xz
src="$work/qemu-11.1.3"
git -C "$src" apply "$work/qemu-gpupv.patch" "$work/qemu-host-loopback.patch"
mkdir -p "$work/control/include/hw/display"
cp "$src/include/hw/display/edid.h" "$work/control/include/hw/display/"
cp "$src/hw/display/edid-generate.c" "$work/control/"
git -C "$src" apply --check "$recipe/fixed-refresh-rate.patch"
git -C "$src" apply "$recipe/fixed-refresh-rate.patch"

git clone --depth 1 --branch virglrenderer-1.3.0 \
    https://gitlab.freedesktop.org/virgl/virglrenderer.git "$work/virglrenderer"
test "$(git -C "$work/virglrenderer" rev-parse HEAD)" = ca50e008863837e094747a69974dde3ae148aeaa
export PKG_CONFIG_PATH="$sdk/lib64/pkgconfig"
meson setup "$work/virgl-build" "$work/virglrenderer" --prefix="$work/virgl" --libdir=lib \
    -Dplatforms=egl -Dvenus=true -Ddrm-renderers=amdgpu-experimental \
    -Dvideo=false -Dtests=false -Dbuildtype=release
ninja -C "$work/virgl-build" install

export PKG_CONFIG_PATH="$work/virgl/lib/pkgconfig:$PKG_CONFIG_PATH"
mkdir "$work/build"
cd "$work/build"
"$src/configure" --target-list=x86_64-softmmu --enable-kvm --enable-slirp \
    --enable-seccomp --enable-dbus-display --enable-pipewire --audio-drv-list=pipewire \
    --enable-libusb --disable-docs --disable-guest-agent --disable-tools --disable-werror \
    --disable-gtk --disable-sdl --enable-opengl --enable-virglrenderer --disable-spice \
    --disable-curses --disable-modules --disable-cap-ng --disable-download \
    "--extra-cflags=-I$sdk/include" \
    "--extra-ldflags=-L$sdk/lib64 -Wl,--disable-new-dtags,-rpath,\$ORIGIN/lib"
LD_LIBRARY_PATH="$work/virgl/lib:$sdk/lib64" ninja -j 4 qemu-system-x86_64
```

Для проверки без ВМ соберите генератор EDID из обеих версий исходников. Команды рассчитаны на то же окружение Bash.

```bash
read -ra glib_flags <<<"$(pkg-config --cflags glib-2.0)"
cflags=(-D_GNU_SOURCE -D_FILE_OFFSET_BITS=64 -Werror "${glib_flags[@]}" -I"$work/build")
cc "${cflags[@]}" -I"$work/control/include" -I"$src/include" \
    "$recipe/edid-check.c" "$work/control/edid-generate.c" -o "$work/check-stock"
cc "${cflags[@]}" -I"$src/include" -DTAPSHIFT_FIXED_REFRESH \
    "$recipe/edid-check.c" "$src/hw/display/edid-generate.c" -o "$work/check-fixed"
for width_height in '1920 1080' '4096 2160'; do
    read -r width height <<<"$width_height"
    "$work/check-stock" "$width" "$height" 0 >"$work/default-stock.edid"
    "$work/check-fixed" "$width" "$height" 0 >"$work/default-fixed.edid"
    cmp "$work/default-stock.edid" "$work/default-fixed.edid"
done
"$work/check-fixed" 1920 1080 120000 >"$work/fixed-120.edid"
edid-decode --check "$work/fixed-120.edid"
if "$work/check-fixed" 3840 2160 120000; then
    exit 1
fi
```

## Проверка на Bazzite

Локальная сборка прошла проверку с системными библиотеками Fedora 45, подписанными пакетами Fedora `libslirp-4.9.3-2.fc45` и `libfdt-1.8.1-6.fc45`, а также с `libvirglrenderer.so.1` и `virgl_render_server` из подписанного Guesthouse 0.19.1. При испытании рядом с QEMU в `lib/` лежали только libslirp, libfdt и virglrenderer. Остальные зависимости загрузились из системы Bazzite. Сборка требует ABI `SLIRP_4.9` и символ GLib `g_variant_builder_init_static`, которых нет в библиотеках штатного комплекта Guesthouse 0.19.1. Для публичной поставки нужен согласованный набор бинарника и библиотек с исходниками и лицензиями. [Рецепт пакета Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/packaging/build-release.sh) · [Подпись пакетов Fedora](https://fedoraproject.org/security/)

При фоновом запуске через обычный Guesthouse с KVM, Landlock, seccomp и `honor-guest-pat=auto` проверен параметр `-global virtio-vga-gl.fixed-refresh-rate=120000` при `xres=1920` и `yres=1080`. Android получил ровно один режим 119,999 Гц. Проверить его можно через `cmd display get-supported-modes 0`, `cmd display get-active-mode 0` и `dumpsys SurfaceFlinger --latency` в уже авторизованной тестовой сессии. Эталон EDID прошёл `edid-decode --check`. Системные параметры частоты Android при проверке остались пустыми.

## Эксперимент с линейными буферами в Zink

Патч `virgl-explicit-linear.patch` запрашивает модификатор `DRM_FORMAT_MOD_LINEAR` для общих GBM-буферов, которым VirGL уже назначил линейную раскладку. При выделении только с флагом `GBM_BO_USE_LINEAR` проверенный Zink возвращал `DRM_FORMAT_MOD_INVALID`. Явный модификатор позволил экспортировать буфер и открыть его как EGLImage. [Zink](https://docs.mesa3d.org/drivers/zink.html)

Примените `drm-render-node.patch` и `virgl-explicit-linear.patch` к исходникам virglrenderer 1.3.0 из выпуска. Для испытания нужны Meson, Ninja и зависимости из рецепта сборки. Соберите библиотеку и вспомогательный процесс из одного дерева исходников.

```sh
meson setup "$build_dir" "$virgl_source" --prefix="$install_dir" --libdir=lib \
  -Dplatforms=egl -Dvenus=true -Ddrm-renderers=amdgpu-experimental \
  -Dvideo=false -Dtests=false -Dbuildtype=release
ninja -C "$build_dir" -j 4 install
```

Используйте эту пару компонентов в отдельном процессе QEMU стенда Waydroid. Пример переменных дочернего процесса приведён ниже.

```sh
LD_LIBRARY_PATH="$install_dir/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
RENDER_SERVER_EXEC_PATH="$install_dir/libexec/virgl_render_server"
export LD_LIBRARY_PATH RENDER_SERVER_EXEC_PATH
export VIRGL_GBM_LAYOUT_ENABLE=1 MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink
```

В офлайн-копии Waydroid GAPPS на Intel Arc B390 прошли три цикла ARM64-пробы. Она передавала по 48 кадров Vulkan до и после пересоздания поверхности. Для каждой из шести поверхностей цвет контрольных пикселей совпал с ожидаемым. В этой же копии TapShift открыл экран входа Google Play. Стенд использовал Fedora QEMU 11.1.3, Mesa 26.3.1 и libdrm 2.4.134. Для включения патча в обычную поставку нужна проверка стабильности и совместимости Guesthouse Android 17.
