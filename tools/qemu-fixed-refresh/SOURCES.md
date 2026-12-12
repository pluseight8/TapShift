# TapShift QEMU и virglrenderer

В архиве находятся исходники `qemu-system-x86_64` для обоих вариантов AppImage и `libvirglrenderer.so.1` для Linux x86‑64. Они собраны под комплект прошивки, библиотек и `virgl_render_server` из подписанного Guesthouse 0.19.1. Исходники и изменения QEMU распространяются на условиях GPLv2 с сохранением лицензий отдельных файлов. Уведомления virglrenderer находятся в `VIRGL-COPYING`. [Лицензия QEMU](https://gitlab.com/qemu-project/qemu/-/blob/v11.1.3/COPYING) · [Рецепт Guesthouse 0.19.1](https://github.com/ruxnlabs/guesthouse/blob/c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7/packaging/build-release.sh)

- `upstream/qemu.tar.xz` — релиз QEMU 11.1.3 с исходниками прошивок.
- `recipe/gl-core.patch` убирает устаревшие вызовы `glEnable(GL_TEXTURE_2D)` из шейдерного вывода QEMU. При завершении сеанса QEMU освобождает массив и буфер вершин через `glDeleteVertexArrays` и `glDeleteBuffers`. Обе сборки AppImage используют этот патч. Только вариант 120 Гц задаёт фиксированную частоту.
- `upstream/ruxn/` — патчи и сценарий сборки Guesthouse из коммита `c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7`.
- `upstream/virglrenderer.tar` — исходники virglrenderer 1.3.0 из коммита `ca50e008863837e094747a69974dde3ae148aeaa`.
- `libraries/` — точные исходные пакеты динамических библиотек Ubuntu из `LIBRARIES.txt` с их комплектами `.dsc`. Исходники пакетов содержат инструкции Debian в `debian/rules` и сведения о лицензиях в `debian/copyright`.
- `recipe/` содержит патчи фиксированной частоты, поиска DRM render node и подготовки общих GBM-буферов, параметры сборки и контрольные суммы. Патч GBM явно задаёт линейный модификатор для общих буферов, которым требуется линейная разметка, и регистрирует буфер только после успешного импорта в EGL, когда он необходим.
- `recipe/arc-linear-nv12.patch` добавляет линейное выделение NV12 для Zink на Arc B390. Две плоскости хранятся в выделенном `memfd`, экспортируются через `udmabuf` в GBM и передаются в EGL. Обычная передача VirtIO копирует данные гостя в те же страницы.

Корневой каталог архива содержит `COPYING`, `COPYING.LIB` и `LICENSE` из релиза QEMU. Окружение сборки закреплено на подписанном снимке Ubuntu `20261211T070000Z`. [Снимки Ubuntu](https://ubuntu.com/server/docs/how-to/software/snapshot-service/) · [Проверка подписей архива Ubuntu](https://documentation.ubuntu.com/security/software-integrity/archive-verification/)

Чтобы проверить архив и повторить сборку, выполните команды из его распакованного корневого каталога. Нужны Linux x86‑64, rootless Podman и `zstd`.

```bash
sha256sum --strict --check SHA256SUMS
bash recipe/build-release.sh ./out
```
