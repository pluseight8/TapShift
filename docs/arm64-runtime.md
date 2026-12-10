# Android с ARM64 на Linux x86-64

TapShift поддерживает отдельный профиль Guesthouse с LineageOS 24 / Android 17 и открытым ARM64-мостом Digitalis. Профиль использует KVM и QEMU с VirGL/Venus. Он изолирован от рабочего Waydroid и хранит свои диски, настройки и сокеты под текущим пользователем. В профиле выключена интеграция microG и отсутствует сеть. Google Play и Brawl Stars в этот профиль не входят. [Документация образа Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/main/guest/android/README.md) · [Digitalis](https://digitalisx64.github.io/)

## Подготовка и откат

Нужны Wayland, доступ пользователя к `/dev/kvm` и render-устройству GPU, Guesthouse 0.19.1 с QEMU из его поставки, `qemu-img` и `curl`. Guesthouse публикует подписанные пакеты Fedora и других дистрибутивов. `guesthouse-vm` должен быть доступен в `PATH`, а средство просмотра `guesthouse-screen` — в `PATH` или `/usr/libexec/guesthouse`. [Установка и ключи Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/main/docs/install.md)

```sh
tapshift pc arm64 prepare
tapshift pc arm64 start
tapshift pc arm64 status
tapshift pc arm64 stop
```

TapShift загружает закреплённый образ объёмом около 1,3 ГиБ с сервера автора и сверяет его длину и SHA-256 с каталогом Guesthouse. Профиль становится активным после создания обоих дисков и выключения сети. При повторном запуске подготовки используется тот же профиль. `tapshift pc arm64 rollback` останавливает отдельную ВМ, отключает профиль в TapShift и выводит каталог сохранённых дисков и настроек. Чтобы вернуть профиль, выполните `tapshift pc arm64 restore PROFILE`, где `PROFILE` — имя этого каталога. Системные службы и конфигурацию Waydroid подготовка и откат не меняют. [Закреплённая версия образа](https://github.com/ruxnlabs/guesthouse/blob/6afddf854a419fa19f6f19dc120952d07210cc07/shared/catalog/src/android.rs)

## Совместимость и графика

| Среда | Что установлено |
| --- | --- |
| Waydroid Android 13 и Teto A13 | ARM64-код реально выполняется. Порт меняет вызовы JNI в ART и использует заглушки для части Vulkan 1.4. Проверка базового Vulkan эти заглушки не устраняет. [Ограничения порта](https://github.com/YuryenUcahh/teto-waydroid-a13/blob/v1.0.0/BUILDING.md) |
| Waydroid Android 16 и новее | Официальный x86-64 OTA пока публикует Android 13. Сторонние сборки WayDroid-ATV для Android 16 и 17 включают проприетарный `libndk_translation` и Widevine. Конфигурация меняет fingerprint. Подходящий путь для Waydroid — собственный образ Android 16 QPR2 или новее с Digitalis, Vulkan и EGL/GLES из той же ветки Android. [Waydroid OTA](https://ota.waydro.id/system/lineage/waydroid_x86_64/VANILLA.json) · [Конфигурация ATV](https://github.com/WayDroid-ATV/android_device_waydroid_waydroid/blob/lineage-24.0/device.mk) · [Интеграция Digitalis](https://digitalisx64.github.io/docs.html) |
| Droidloom Android 17 и Teto | Применим для изучения моста и работы с Mesa. Опубликованный runtime переписывает свойства сборки и задаёт гостю синтетический Verified Boot. TapShift использует другой образ. [Свойства Android](https://github.com/denialwm/droidloom/blob/v0.1.0-64/runtime/droidloom-supervisor/src/app_properties.rs) · [Аргументы загрузки](https://github.com/denialwm/droidloom/blob/v0.1.0-64/runtime/droidloom-supervisor/src/development.rs) |
| OpenBook Android 17 и Digitalis | Подписанный preview.4 выполнил ARM64 JNI в ВМ с SELinux Enforcing. Графические проверки в штатном профиле обнаружили SwiftShader. При попытке Venus на Arc B390 SurfaceFlinger остановил загрузку из-за ошибки выделения буфера. [Релиз](https://github.com/Mhsbrian/OpenBook/releases/tag/v0.1.0-preview.4) |
| Guesthouse Android 17 и Digitalis | Опубликованный образ загрузился на Bazzite с KVM и QEMU из подписанного пакета Guesthouse. Подтверждена загрузка Android. Результат аппаратной пробы ARM64 относится к строке Waydroid Android 13. [Графический стек Guesthouse](https://github.com/ruxnlabs/guesthouse/blob/main/docs/android.md) |

На Bazzite с Intel Arc B390 `8086:b080` собственный ARM64 APK прошёл CPU, GLES и Vulkan в отдельной Fedora 45 с Waydroid Android 13 VANILLA и Teto. GLES 3.2 через VirGL сверил 16 байт пикселей. Vulkan 1.4.334 через Venus сверил 4096 байт после выполнения команды GPU. Secure Boot и SELinux хоста оставались включены. В гостевой Fedora SELinux был `Enforcing`, а `getenforce` внутри контейнера Android сообщил `Disabled`. [Сборка и запуск проб](../tools/arm64-probe/README.md)

## Google Play

На штатном Waydroid GAPPS пользователь получил сообщение `Couldn't fix device certification issue`. Отдельный профиль Android 17 не устраняет сертификацию устройства. Установка оригинальной Brawl Stars остаётся открытой до допуска со стороны официального магазина. Матч, управление, FPS и задержка в самой игре пока не измерены. [Правила сертификации Google](https://support.google.com/googleplay/answer/7165974) · [Лицензирование Waydroid](https://waydro.id/licensing.html)
