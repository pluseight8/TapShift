# TapShift Android graphics probe

The probe renders six moving rectangles through GLES in an independent Android activity. It needs no Google services, network permission, storage permission or game data. Use it on a development Android device you control.

With an already running local ADB server and an authorized device, this command reads the Android version, ABIs, SurfaceFlinger compositor renderer and Vulkan device inventory. Use the exact serial from `adb devices -l`.

```sh
python3 tools/measure-android.py --serial SERIAL
```

For a workload run, install Android SDK Platform 35, Build Tools 35.0.0, JDK 17 or newer and `zip` through your development environment. Point `ANDROID_HOME` at that SDK.

```sh
bash tools/android-probe/build.sh /tmp/tapshift-graphics-probe.apk
adb -s SERIAL install /tmp/tapshift-graphics-probe.apk
python3 tools/measure-android.py --serial SERIAL --workload --seconds 15
adb -s SERIAL uninstall io.github.pluseight8.tapshiftprobe
```

The build uses a fresh temporary development signing key. Uninstall an older copy of the probe before installing a newly built one. The script starts only that diagnostic activity and uses the existing ADB server on localhost. No package is downloaded or installed by the measurement script. To collect input timing, use the mouse, keyboard, touch screen or gamepad in the visible probe window during the run.

- `surfaceflinger_gles` describes the Android compositor. `app_gles` describes the current GLES context of the workload. Software markers flag commonly known CPU renderers. Vulkan is reported separately. A loader version or an incomplete device entry alone gives no physical GPU or Vulkan compatibility result.
- `draw_callbacks` measures intervals between GLES workload callbacks. `surfaceflinger.present_interval_ms` uses valid actual presentation timestamps for the workload surface when Android exposes them. It is empty if the compositor or guest display does not provide usable fences.
- `input_ms` starts with timestamps already inside Android. It reports dispatch and time until GLES commands for the changed rectangle have been issued. It excludes host input transport, GPU completion, compositing, scanout and panel response. Multiple input events before the same draw may coalesce into one sample. An empty report means the activity did not observe a supported event.

The output describes a small synthetic workload. Keep separate records for the exact runtime, renderer, resolution, refresh mode and measurement window when comparing systems. [ADB](https://developer.android.com/tools/adb) · [Android FrameTimeline](https://perfetto.dev/docs/data-sources/frametimeline)
