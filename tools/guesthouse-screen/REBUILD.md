# Rebuild the Guesthouse viewer shipped with TapShift

This tree is Guesthouse 0.19.1 from commit `c1d158f97f0b7b0e8ee2971209e10a8e4b19e3d7` with the TapShift changes applied. It includes the locked Rust dependencies in `vendor-crates` and their licenses. Guesthouse is distributed under GPL-2.0-or-later. See `LICENSE` and `THIRD-PARTY.md`.

On Linux x86-64, install Rust 1.100.1, a system linker, `pkg-config`, `libudev-dev`, `libxkbcommon-dev` and `libxkbcommon-x11-dev`. Run from this directory.

```bash
CARGO_PROFILE_RELEASE_STRIP=symbols CARGO_INCREMENTAL=0 \
  cargo build --offline --locked --release -p guesthouse-screen
```

The viewer is `target/release/guesthouse-screen`.

The Android Wayland viewer loads system EGL and GBM at runtime to copy QEMU DMA buffers on the GPU. Shared memory remains available when the GPU path is unavailable. Set `TAPSHIFT_QEMU_SHARED_MEMORY=1` to select shared memory for comparison.
