"""Run the packaged Waydroid ADB worker without connecting to any device."""

import base64
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import tempfile


def check(image):
    with tempfile.TemporaryDirectory(prefix="ts-worker-", dir="/tmp") as directory:
        runtime = Path(directory)
        with subprocess.Popen(
            [image, "--appimage-extract-and-run", "--waydroid-adb-worker"],
            env={**os.environ, "XDG_RUNTIME_DIR": directory},
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True,
        ) as process:
            try:
                if not select.select([process.stdout], [], [], 20)[0]:
                    raise TimeoutError("ADB worker did not report readiness")
                endpoint = Path(os.fsdecode(process.stdout.readline().rstrip(b"\n")))
                if not (endpoint.is_socket() and endpoint.parent.parent == runtime
                        and endpoint.parent.stat().st_mode & 0o077 == 0):
                    raise RuntimeError("Expected a private user socket")
                public = endpoint.parent / ".android" / "adbkey.pub"
                if public.is_symlink() or not public.is_file() or public.stat().st_size > 4096:
                    raise RuntimeError("Missing temporary ADB public key")
                encoded, *_ = public.read_bytes().split()
                if len(base64.b64decode(encoded, validate=True)) != 524:
                    raise RuntimeError("Unexpected Android ADB public key format")
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(3)
                    client.connect(str(endpoint))
                    client.sendall(b"000ehost:devices-l")
                    # The status and hexadecimal length may arrive separately.
                    # Timed sockets can return a short recv even with MSG_WAITALL.
                    with client.makefile("rb") as response:
                        header = response.read(8)
                    if len(header) < 8:
                        raise RuntimeError("ADB closed before returning the device list length")
                    if header != b"OKAY0000":
                        raise RuntimeError("ADB started with unexpected devices")
            finally:
                process.stdin.close()
                try:
                    if process.wait(timeout=10) != 0:
                        raise RuntimeError("ADB worker failed")
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
                    raise
        if list(runtime.iterdir()):
            raise RuntimeError("Temporary ADB files were not removed")
        print(f"{image} — isolated ADB ready, no devices, clean shutdown")


for appimage in sys.argv[1:]:
    check(appimage)
