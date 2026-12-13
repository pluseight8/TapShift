"""Intel DMA-BUF and explicit sync regression check in a private compositor.

Only the test's own Vulkan client emits a protocol trace. No user Wayland
socket, Android instance, screen capture or input device participates.
"""
import os
from pathlib import Path
import re
import socket
import statistics
import subprocess
import time


def check_environment():
    if (not __debug__ or socket.gethostname() != "tapshift-input-fixture"
            or os.environ.get("HOME") != "/tmp/tester" or Path("/dev/input").exists()
            or not Path("/worker").is_file() or not Path("/dev/dri/renderD128").is_char_device()):
        raise SystemExit("Use tools/wayland-input/run.sh --gpu")
    compositor = Path("/proc") / os.environ["COMPOSITOR_PID"] / "fd"
    assert any(fd.readlink() == Path("/dev/dri/renderD128") for fd in compositor.iterdir())


def render(display, count):
    # Mesa's FIFO fallback uses frame callbacks. Check the actual fence
    # requests and callback timestamps, not the number of submitted buffers.
    env = dict(os.environ, WAYLAND_DISPLAY=display, WAYLAND_DEBUG="client")
    result = subprocess.run(
        ["vkcube", "--wsi", "wayland", "--suppress_popups", "--present_mode", "2",
         "--c", str(count), "--width", "1152", "--height", "648"],
        env=env, capture_output=True, text=True, timeout=16, check=True,
    )
    trace = result.stderr
    assert "zwp_linux_buffer_params_v1" in trace and ".create_immed(" in trace
    for what in ("set_acquire_point", "set_release_point"):
        assert trace.count(f".{what}(") == count, what
    # Exclude zero-valued round trips and allow for callbacks still in flight
    # on shutdown. The 32-bit millisecond clock can wrap during this run.
    callbacks = [
        int(t) for t in re.findall(r"wl_callback[#@]\d+\.done\((\d+)\)", trace)
        if int(t) != 0
    ]
    assert len(callbacks) >= count - 12, len(callbacks)
    ms = [(b - a) % 2**32 for a, b in zip(callbacks[24:], callbacks[25:])]
    assert ms and 0 < sum(ms) and max(ms) < 1000, ms[:10]
    print(f"{count} acquire/release pairs, {len(callbacks)} callbacks, "
          f"{1000 / statistics.mean(ms):.2f} Hz after warmup, longest gap {max(ms)} ms")


def main():
    check_environment()
    worker = subprocess.Popen(
        ["/worker", "--waydroid-input-worker"], stdout=subprocess.PIPE, text=True,
    )
    try:
        private = worker.stdout.readline().strip()
        assert re.fullmatch(r"tapshift-input-[a-zA-Z0-9]{10}", private)
        assert Path(os.environ["XDG_RUNTIME_DIR"], private, "w").is_socket()
        fds = Path(f"/proc/{worker.pid}/fd")
        baseline = len(list(fds.iterdir()))
        for _ in range(3):
            render(private + "/w", 480)
            for _ in range(50):
                if len(list(fds.iterdir())) == baseline:
                    break
                time.sleep(.02)
            assert worker.poll() is None
            assert len(list(fds.iterdir())) == baseline, "display descriptors were not released"
    finally:
        worker.terminate()
        worker.wait(timeout=2)


if __name__ == "__main__":
    main()
